import test from 'node:test';
import assert from 'node:assert/strict';
import {
  resolveTier,
  browserCanPlayTier,
  buildStreamParams,
  isPendingLiveTranscodeState,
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

  // Lossless names a FLAC's file itself: a server with a mirror gives other bytes at home than outside, and a browser
  // reads on without saying which it began with. One of more than 24 bits, or a live transcode at an offset, does not.
  const lossless = (track, more = {}) => buildStreamParams({ track, setting: 'lossless', serverHasRenditions: true, canPlayTrack: true, audioEl, ...more });
  assert.deepEqual(lossless(flac), { params: { id: 'f1', sonusQuality: 'original' }, requestedTier: 'lossless' });
  assert.deepEqual(lossless({ ...flac, suffix: 'FLAC', bitDepth: 24 }).params, { id: 'f1', sonusQuality: 'original' });
  assert.deepEqual(lossless({ ...flac, bitDepth: 32 }).params, { id: 'f1', sonusQuality: 'lossless' });
  assert.deepEqual(lossless({ id: 'w1', suffix: 'wav' }).params, { id: 'w1', sonusQuality: 'lossless' });
  assert.deepEqual(lossless(flac, { timeOffset: 45 }).params, { id: 'f1', sonusQuality: 'lossless', timeOffset: 45 });

  const plainWv = buildStreamParams({ track: wv, setting: 'auto', metered: false, alwaysOriginal: false, serverHasRenditions: false, canPlayTrack: false, audioEl });
  assert.deepEqual(plainWv.params, { id: 'wv1', format: 'opus', maxBitRate: 320 });
  assert.equal(plainWv.requestedTier, null);

  // timeOffset is ONLY emitted when serverHasRenditions=true and a non-original sonusQuality tier is used (review3 §2 web #1)
  const legacySeek = buildStreamParams({ track: wv, setting: 'high', serverHasRenditions: false, canPlayTrack: false, audioEl, timeOffset: 45 });
  assert.deepEqual(legacySeek.params, { id: 'wv1', format: 'opus', maxBitRate: 320 });
  assert.equal('timeOffset' in legacySeek.params, false);

  const renditionSeek = buildStreamParams({ track: flac, setting: 'high', serverHasRenditions: true, canPlayTrack: true, audioEl, timeOffset: 45.9 });
  assert.deepEqual(renditionSeek.params, { id: 'f1', sonusQuality: 'high', timeOffset: 45 });

  const originalSeek = buildStreamParams({ track: flac, setting: 'auto', alwaysOriginal: true, serverHasRenditions: true, canPlayTrack: true, audioEl, timeOffset: 45 });
  assert.deepEqual(originalSeek.params, { id: 'f1', sonusQuality: 'original' });
  assert.equal('timeOffset' in originalSeek.params, false);

  // A plain transcode on a playback-library server (always-original on a format the browser cannot play): never
  // seekable, so a seek asks for it at the offset; it used to drop timeOffset, and the song restarted at 0:00 while the
  // bar showed the seek (review 4 §2.8). An old server still gets exactly what it got before (legacySeek above).
  const originalWvSeek = buildStreamParams({ track: wv, setting: 'auto', alwaysOriginal: true, serverHasRenditions: true, canPlayTrack: false, audioEl, timeOffset: 45.9 });
  assert.deepEqual(originalWvSeek.params, { id: 'wv1', format: 'opus', maxBitRate: 320, timeOffset: 45 });
  assert.equal(originalWvSeek.requestedTier, null);
  const originalWvStart = buildStreamParams({ track: wv, setting: 'auto', alwaysOriginal: true, serverHasRenditions: true, canPlayTrack: false, audioEl, timeOffset: 0.5 });
  assert.deepEqual(originalWvStart.params, { id: 'wv1', format: 'opus', maxBitRate: 320 }, 'under a second: from the start, no timeOffset');
});

test('isPendingLiveTranscodeState gates legacy servers, cache misses, ready renditions, and playable lossy originals (review3 §1.2, §2 web #1)', () => {
  const flac = { id: 'f1', suffix: 'flac', bitrate: 900 };
  const mp3_320 = { id: 'm1', suffix: 'mp3', bitrate: 320 };
  const mp3_128 = { id: 'm2', suffix: 'mp3', bitrate: 128 };
  const wv = { id: 'wv1', suffix: 'wv', bitrate: 2400 };
  const wma = { id: 'w1', suffix: 'wma', bitrate: 192 };

  const pendingFlac = { sourceFormat: 'flac', sourceLossless: true, sourceBitRate: 900, renditions: [] };
  const readyFlacHigh = { ...pendingFlac, renditions: [{ tier: 'high', format: 'opus', bitRate: 160 }] };
  const pendingMp3_320 = { sourceFormat: 'mp3', sourceLossless: false, sourceBitRate: 320, renditions: [] };
  const pendingMp3_128 = { sourceFormat: 'mp3', sourceLossless: false, sourceBitRate: 128, renditions: [] };
  const pendingWv = { sourceFormat: 'wv', sourceLossless: true, sourceBitRate: 2400, renditions: [] };
  const readyWv = { ...pendingWv, renditions: [{ tier: 'lossless', format: 'flac', bitRate: 2400 }] };
  const pendingWma = { sourceFormat: 'wma', sourceLossless: false, sourceBitRate: 192, renditions: [] };
  const readyWma = { ...pendingWma, renditions: [{ tier: 'high', format: 'opus', bitRate: 160 }] };

  // Legacy server (no sonusRenditions) MUST NEVER be treated as pending live transcode
  assert.equal(isPendingLiveTranscodeState({ track: wv, requestedTier: null, renditions: pendingWv, serverHasRenditions: false, canPlayTrack: false }), false);
  assert.equal(isPendingLiveTranscodeState({ track: flac, requestedTier: 'high', renditions: pendingFlac, serverHasRenditions: false, canPlayTrack: true }), false);

  // Cache miss (renditions == null) MUST NOT assume pending (avoids false timeOffset after refresh / Connect takeover)
  assert.equal(isPendingLiveTranscodeState({ track: flac, requestedTier: 'high', renditions: null, serverHasRenditions: true, canPlayTrack: true }), false);
  assert.equal(isPendingLiveTranscodeState({ track: wv, requestedTier: 'lossless', renditions: null, serverHasRenditions: true, canPlayTrack: false }), false);

  // Pending FLAC on high -> true; once ready -> false; lossless on playable FLAC -> false
  assert.equal(isPendingLiveTranscodeState({ track: flac, requestedTier: 'high', renditions: pendingFlac, serverHasRenditions: true, canPlayTrack: true }), true);
  assert.equal(isPendingLiveTranscodeState({ track: flac, requestedTier: 'high', renditions: readyFlacHigh, serverHasRenditions: true, canPlayTrack: true }), false);
  assert.equal(isPendingLiveTranscodeState({ track: flac, requestedTier: 'lossless', renditions: pendingFlac, serverHasRenditions: true, canPlayTrack: true }), false);

  // Playable lossy MP3 320 at veryHigh/lossless is served original -> NOT pending; at high -> pending until ready
  assert.equal(isPendingLiveTranscodeState({ track: mp3_320, requestedTier: 'veryHigh', renditions: pendingMp3_320, serverHasRenditions: true, canPlayTrack: true }), false);
  assert.equal(isPendingLiveTranscodeState({ track: mp3_320, requestedTier: 'lossless', renditions: pendingMp3_320, serverHasRenditions: true, canPlayTrack: true }), false);
  assert.equal(isPendingLiveTranscodeState({ track: mp3_320, requestedTier: 'high', renditions: pendingMp3_320, serverHasRenditions: true, canPlayTrack: true }), true);

  // Low-bitrate MP3 128 at high does not up-transcode -> served original -> NOT pending
  assert.equal(isPendingLiveTranscodeState({ track: mp3_128, requestedTier: 'high', renditions: pendingMp3_128, serverHasRenditions: true, canPlayTrack: true }), false);

  // Unplayable WavPack & WMA pending -> true, ready -> false
  assert.equal(isPendingLiveTranscodeState({ track: wv, requestedTier: 'lossless', renditions: pendingWv, serverHasRenditions: true, canPlayTrack: false }), true);
  assert.equal(isPendingLiveTranscodeState({ track: wv, requestedTier: 'lossless', renditions: readyWv, serverHasRenditions: true, canPlayTrack: false }), false);
  assert.equal(isPendingLiveTranscodeState({ track: wma, requestedTier: 'lossless', renditions: pendingWma, serverHasRenditions: true, canPlayTrack: false }), true);
  assert.equal(isPendingLiveTranscodeState({ track: wma, requestedTier: 'lossless', renditions: readyWma, serverHasRenditions: true, canPlayTrack: false }), false);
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

  // Playable lossy MP3 320 at veryHigh/lossless serves original MP3 320 (NOT Opus 256, review3 §3); at high transcodes to Opus 160
  const pendingMp3 = { sourceFormat: 'mp3', sourceLossless: false, sourceSampleRate: 44100, sourceBitDepth: 0, sourceBitRate: 320, renditions: [] };
  const mp3Track = { suffix: 'mp3', codec: 'MP3', bitDepth: 0, sampleRate: 44100, bitrate: 320 };
  assert.equal(formatQualityBadge({ renditions: pendingMp3, track: mp3Track, requestedTier: 'veryHigh' }).text, 'MP3 320');
  assert.equal(formatQualityBadge({ renditions: pendingMp3, track: mp3Track, requestedTier: 'lossless' }).text, 'MP3 320');
  assert.equal(formatQualityBadge({ renditions: pendingMp3, track: mp3Track, requestedTier: 'high' }).text, 'Opus 160');
});

test('isMeteredConnection detects cellular and saveData', () => {
  assert.equal(isMeteredConnection({}), false);
  assert.equal(isMeteredConnection({ connection: { type: 'wifi', saveData: false } }), false);
  assert.equal(isMeteredConnection({ connection: { type: 'cellular', saveData: false } }), true);
  assert.equal(isMeteredConnection({ connection: { type: 'wifi', saveData: true } }), true);
});
