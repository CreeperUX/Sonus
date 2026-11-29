import test from 'node:test';
import assert from 'node:assert/strict';
import {
  resolveTier,
  browserCanPlayTier,
  buildStreamParams,
  computeLoudnessGain,
  formatSampleRate,
  formatQualityBadge,
  isMeteredConnection,
} from '../src/api/quality.js';

test('resolveTier returns null without sonusRenditions and respects alwaysOriginal', () => {
  assert.equal(resolveTier({ setting: 'auto', metered: false, alwaysOriginal: false, autoDowngradeSteps: 0, serverHasRenditions: false }), null);
  assert.equal(resolveTier({ setting: 'normal', metered: true, alwaysOriginal: true, autoDowngradeSteps: 3, serverHasRenditions: true }), 'original');
});

test('resolveTier auto defaults and only auto-downgrades on Auto', () => {
  assert.equal(resolveTier({ setting: 'auto', metered: false, autoDowngradeSteps: 0, serverHasRenditions: true }), 'lossless');
  assert.equal(resolveTier({ setting: 'auto', metered: false, autoDowngradeSteps: 1, serverHasRenditions: true }), 'veryHigh');
  assert.equal(resolveTier({ setting: 'auto', metered: false, autoDowngradeSteps: 2, serverHasRenditions: true }), 'high');
  assert.equal(resolveTier({ setting: 'auto', metered: false, autoDowngradeSteps: 3, serverHasRenditions: true }), 'normal');

  assert.equal(resolveTier({ setting: 'auto', metered: true, autoDowngradeSteps: 0, serverHasRenditions: true }), 'high');
  assert.equal(resolveTier({ setting: 'auto', metered: true, autoDowngradeSteps: 1, serverHasRenditions: true }), 'normal');
  assert.equal(resolveTier({ setting: 'auto', metered: true, autoDowngradeSteps: 2, serverHasRenditions: true }), 'normal');
  assert.equal(resolveTier({ setting: 'auto', metered: true, autoDowngradeSteps: 3, serverHasRenditions: true }), 'normal');

  // Forced manual tiers never downgrade
  assert.equal(resolveTier({ setting: 'lossless', metered: true, autoDowngradeSteps: 3, serverHasRenditions: true }), 'lossless');
  assert.equal(resolveTier({ setting: 'veryHigh', metered: false, autoDowngradeSteps: 3, serverHasRenditions: true }), 'veryHigh');
});

test('browserCanPlayTier probes audio/ogg; codecs=opus (not audio/opus)', () => {
  const probed = [];
  const fakeAudio = {
    canPlayType(mime) {
      probed.push(mime);
      if (mime === 'audio/ogg; codecs=opus') return 'probably';
      if (mime === 'audio/flac') return 'probably';
      return '';
    },
  };
  assert.equal(browserCanPlayTier('high', fakeAudio), true);
  assert.equal(browserCanPlayTier('lossless', fakeAudio), true);
  assert.deepEqual(probed, ['audio/ogg; codecs=opus', 'audio/flac']);

  const noOpus = { canPlayType: () => '' };
  assert.equal(browserCanPlayTier('high', noOpus), false);
  assert.equal(browserCanPlayTier('original', noOpus), true);
});

test('computeLoudnessGain handles EBU R128, peak protection, and ReplayGain fallback', () => {
  const loud = { trackLufs: -10, trackPeak: 0.95, albumLufs: -12, albumPeak: 0.98 };
  assert.equal(computeLoudnessGain({ level: 'off', mode: 'album', loudness: loud, rgAlbum: -6, rgTrack: -5 }), 1);
  assert.ok(Math.abs(computeLoudnessGain({ level: 'normal', mode: 'album', loudness: loud }) - 10 ** (-2 / 20)) < 0.005);
  assert.ok(Math.abs(computeLoudnessGain({ level: 'normal', mode: 'track', loudness: loud }) - 10 ** (-4 / 20)) < 0.005);

  const quiet = { trackLufs: -24, trackPeak: 0.5, albumLufs: -24, albumPeak: 0.5 };
  assert.ok(Math.abs(computeLoudnessGain({ level: 'loud', mode: 'track', loudness: quiet, allowBoost: true }) - 2.0) < 0.001);
  assert.equal(computeLoudnessGain({ level: 'loud', mode: 'track', loudness: quiet, allowBoost: false }), 1.0);

  // ReplayGain fallback relative to -18 LUFS
  assert.ok(Math.abs(computeLoudnessGain({ level: 'quiet', mode: 'track', rgTrack: -6 }) - 10 ** (-6 / 20)) < 0.005);
  assert.ok(Math.abs(computeLoudnessGain({ level: 'normal', mode: 'track', rgTrack: -6 }) - 10 ** (-2 / 20)) < 0.005);

  // Missing peak must cap positive boost at 1.0 (attenuation-only)
  const noPeak = { trackLufs: -24, trackPeak: null, albumLufs: -24, albumPeak: null };
  assert.equal(computeLoudnessGain({ level: 'loud', mode: 'track', loudness: noPeak, allowBoost: true }), 1.0);
  assert.equal(computeLoudnessGain({ level: 'loud', mode: 'track', rgTrack: 0, allowBoost: true }), 1.0);

  // With ReplayGain peak provided (0.5), safe boost up to 2.0x is permitted
  assert.ok(Math.abs(computeLoudnessGain({ level: 'loud', mode: 'track', rgTrack: 0, rgTrackPeak: 0.5, allowBoost: true }) - 2.0) < 0.001);
});

test('buildStreamParams sends fallback format=opus on unplayable files and falls back under alwaysOriginal', () => {
  const audioEl = { canPlayType: m => (m === 'audio/flac' || m === 'audio/ogg; codecs=opus' ? 'probably' : '') };
  const wv = { id: 'wv1', suffix: 'wv' };
  const flac = { id: 'f1', suffix: 'flac' };

  const pendingWv = buildStreamParams({ track: wv, setting: 'auto', metered: false, alwaysOriginal: false, serverHasRenditions: true, canPlayTrack: false, audioEl });
  assert.deepEqual(pendingWv.params, { id: 'wv1', sonusQuality: 'lossless', format: 'opus', maxBitRate: 320 });
  assert.equal(pendingWv.requestedTier, 'lossless');

  const origWv = buildStreamParams({ track: wv, setting: 'auto', metered: false, alwaysOriginal: true, serverHasRenditions: true, canPlayTrack: false, audioEl });
  assert.deepEqual(origWv.params, { id: 'wv1', format: 'opus', maxBitRate: 320 });
  assert.equal(origWv.requestedTier, null);

  const origFlac = buildStreamParams({ track: flac, setting: 'auto', metered: false, alwaysOriginal: true, serverHasRenditions: true, canPlayTrack: true, audioEl });
  assert.deepEqual(origFlac.params, { id: 'f1', sonusQuality: 'original' });
  assert.equal(origFlac.requestedTier, 'original');

  const plainWv = buildStreamParams({ track: wv, setting: 'auto', metered: false, alwaysOriginal: false, serverHasRenditions: false, canPlayTrack: false, audioEl });
  assert.deepEqual(plainWv.params, { id: 'wv1', format: 'opus', maxBitRate: 320 });
  assert.equal(plainWv.requestedTier, null);
});

test('formatQualityBadge formats zh-CN and en badges from renditions and track metadata', () => {
  assert.equal(formatSampleRate(44100), '44.1 kHz');
  assert.equal(formatSampleRate(96000), '96 kHz');

  const rend = {
    sourceFormat: 'flac', sourceLossless: true, sourceSampleRate: 96000, sourceBitDepth: 24, sourceBitRate: 2900,
    renditions: [
      { tier: 'lossless', format: 'flac', sampleRate: 96000, bitDepth: 24, bitRate: 2800 },
      { tier: 'high', format: 'opus', sampleRate: 48000, bitDepth: 0, bitRate: 160 },
    ],
  };
  const bZh = formatQualityBadge({ renditions: rend, requestedTier: 'lossless', locale: 'zh-CN' });
  assert.equal(bZh.text, '无损 · 96 kHz/24 位');
  assert.equal(bZh.isLossless, true);
  assert.equal(bZh.isHiRes, true);

  const bEn = formatQualityBadge({ renditions: rend, requestedTier: 'lossless', locale: 'en' });
  assert.equal(bEn.text, 'Lossless · 96 kHz/24-bit');

  const bOpus = formatQualityBadge({ renditions: rend, requestedTier: 'high', locale: 'zh-CN' });
  assert.equal(bOpus.text, 'Opus 160');
  assert.equal(bOpus.isLossless, false);

  const dsd = { suffix: 'dsf', codec: 'DSD64', bitDepth: 1, sampleRate: 2822400, bitrate: 5644 };
  assert.equal(formatQualityBadge({ track: dsd, requestedTier: null }).text, 'Opus 320');

  // Pending renditions on unplayable lossless (APE/WV/DSF): browser requests format=opus&maxBitRate=320 fallback
  const pendingWv = { sourceFormat: 'wv', sourceLossless: true, sourceSampleRate: 96000, sourceBitDepth: 24, sourceBitRate: 2400, renditions: [] };
  const wvTrack = { suffix: 'wv', codec: 'WavPack', bitDepth: 24, sampleRate: 96000, bitrate: 2400 };
  const pendingWvLossless = formatQualityBadge({ renditions: pendingWv, track: wvTrack, requestedTier: 'lossless' });
  assert.equal(pendingWvLossless.text, 'Opus 320');
  assert.equal(pendingWvLossless.isLossless, false);
  assert.equal(formatQualityBadge({ renditions: pendingWv, track: wvTrack, requestedTier: 'high' }).text, 'Opus 160');

  // Pending and ready unplayable lossy (WMA/MPC): lossless/veryHigh map to high Opus 160 on the server
  const pendingWma = { sourceFormat: 'wma', sourceLossless: false, sourceSampleRate: 44100, sourceBitDepth: 0, sourceBitRate: 128, renditions: [] };
  const wmaTrack = { suffix: 'wma', codec: 'WMA', bitDepth: 0, sampleRate: 44100, bitrate: 128 };
  assert.equal(formatQualityBadge({ renditions: pendingWma, track: wmaTrack, requestedTier: 'lossless' }).text, 'Opus 160');
  assert.equal(formatQualityBadge({ renditions: pendingWma, track: wmaTrack, requestedTier: 'veryHigh' }).text, 'Opus 160');
  assert.equal(formatQualityBadge({ renditions: pendingWma, track: wmaTrack, requestedTier: 'normal' }).text, 'Opus 96');
  const readyWma = { ...pendingWma, renditions: [{ tier: 'high', format: 'opus', sampleRate: 48000, bitDepth: 0, bitRate: 160 }] };
  assert.equal(formatQualityBadge({ renditions: readyWma, track: wmaTrack, requestedTier: 'lossless' }).text, 'Opus 160');

  // Pending lossy tier on playable lossless (FLAC) transcodes to Opus; pending lossless serves original FLAC
  const pendingFlac = { sourceFormat: 'flac', sourceLossless: true, sourceSampleRate: 44100, sourceBitDepth: 16, sourceBitRate: 900, renditions: [] };
  const flacTrack = { suffix: 'flac', codec: 'FLAC', bitDepth: 16, sampleRate: 44100, bitrate: 900 };
  assert.equal(formatQualityBadge({ renditions: pendingFlac, track: flacTrack, requestedTier: 'high' }).text, 'Opus 160');
  assert.equal(formatQualityBadge({ renditions: pendingFlac, track: flacTrack, requestedTier: 'lossless' }).text, '无损 · 44.1 kHz/16 位');
});

test('isMeteredConnection detects cellular and saveData', () => {
  assert.equal(isMeteredConnection({}), false);
  assert.equal(isMeteredConnection({ connection: { type: 'wifi', saveData: false } }), false);
  assert.equal(isMeteredConnection({ connection: { type: 'cellular', saveData: false } }), true);
  assert.equal(isMeteredConnection({ connection: { type: 'wifi', saveData: true } }), true);
});
