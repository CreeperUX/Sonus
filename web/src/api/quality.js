// Pure streaming-quality, auto-downgrade, EBU R128 loudness-gain, browser codec-capability, and playback-bar badge
// helpers shared by web/src/api/subsonic.js, web/src/shell/bar.js, web/src/views/now.js, and unit tests.

export const TIER_LADDER = ['lossless', 'veryHigh', 'high', 'normal'];
export const TARGET_LUFS = { off: null, quiet: -18, normal: -14, loud: -11 };
const LOSSLESS_FORMATS = new Set(['flac', 'wav', 'alac', 'aiff', 'ape', 'wv', 'dsf', 'dff']);
const LEGACY_TRANSCODED = new Set(['dsf', 'dff', 'ape', 'wv', 'tta', 'tak', 'wma', 'mpc', 'aif', 'aiff']);
const UNPLAYABLE_LOSSY = new Set(['wma', 'mpc']);
const TIER_KBPS = { veryHigh: 256, high: 160, normal: 96 };

/** Detects cellular or Save-Data connections when the Network Information API is available; defaults to Wi-Fi. */
export function isMeteredConnection(nav = globalThis.navigator) {
  const c = nav?.connection;
  if (!c) return false;
  return c.type === 'cellular' || c.saveData === true;
}

/**
 * Resolves the `sonusQuality` query parameter to send on `stream`, or null when the server does not advertise
 * `sonusRenditions`. Auto-downgrade only applies when the active network's preference is `auto`.
 */
export function resolveTier({ setting = 'auto', metered = false, alwaysOriginal = false, autoDowngradeSteps = 0, serverHasRenditions = false }) {
  if (!serverHasRenditions) return null;
  if (alwaysOriginal) return 'original';
  if (setting === 'lossless' || setting === 'veryHigh' || setting === 'high' || setting === 'normal') return setting;
  const base = metered ? 2 : 0;
  const idx = Math.max(0, Math.min(TIER_LADDER.length - 1, base + Math.max(0, autoDowngradeSteps | 0)));
  return TIER_LADDER[idx];
}

/**
 * Checks whether the browser `<audio>` element can decode the container/codec used by a rendition tier.
 * Always probes `audio/ogg; codecs=opus` (Chromium returns "" for bare `audio/opus`, per docs/streaming-renditions.md §12.4).
 */
export function browserCanPlayTier(tier, audioEl) {
  if (!tier || tier === 'original') return true;
  if (!audioEl?.canPlayType) return true;
  if (tier === 'lossless') return audioEl.canPlayType('audio/flac') !== '';
  if (tier === 'veryHigh' || tier === 'high' || tier === 'normal') return audioEl.canPlayType('audio/ogg; codecs=opus') !== '';
  return true;
}

/**
 * Whether lossless is asked for as the file itself. A Sonus server with a mirror (docs/r2-mirror.md) gives a FLAC of at
 * most 24 bits as it is away from home and as its rendition at home: the same samples in other bytes. A browser reads
 * on under one address without saying which it began with, so a page carried out of the house must name the file.
 */
function losslessAsItIs(track) {
  return String(track.suffix ?? '').toLowerCase() === 'flac' && !(track.bitDepth > 24);
}

/**
 * Builds the `stream` query parameters and tracked `requestedTier` for a track:
 * - Playable tier on a rendition server: includes `sonusQuality`, plus `format=opus&maxBitRate=320` when the
 *   source container itself is not directly playable by the browser (so pending fallback transcodes cleanly).
 * - `alwaysOriginal` on an unplayable source: falls back to legacy `format=opus&maxBitRate=320` (omits `sonusQuality=original`).
 */
export function buildStreamParams({
  track,
  setting = 'auto',
  metered = false,
  alwaysOriginal = false,
  autoDowngradeSteps = 0,
  serverHasRenditions = false,
  canPlayTrack = true,
  audioEl = null,
  timeOffset = 0,
}) {
  const tier = resolveTier({ setting, metered, alwaysOriginal, autoDowngradeSteps, serverHasRenditions });
  if (tier && tier !== 'original' && browserCanPlayTier(tier, audioEl)) {
    const asItIs = tier === 'lossless' && losslessAsItIs(track) && !(timeOffset >= 1);
    const params = canPlayTrack
      ? { id: track.id, sonusQuality: asItIs ? 'original' : tier }
      : { id: track.id, sonusQuality: tier, format: 'opus', maxBitRate: 320 };
    if (serverHasRenditions && timeOffset >= 1) {
      params.timeOffset = Math.floor(timeOffset);
    }
    return { params, requestedTier: tier };
  }
  if (tier === 'original' && canPlayTrack) {
    return { params: { id: track.id, sonusQuality: 'original' }, requestedTier: 'original' };
  }
  if (canPlayTrack) return { params: { id: track.id }, requestedTier: null };
  // A plain transcode (no tier: always-original on a format the browser cannot play, or a tier the browser cannot
  // play): never seekable, so a seek asks for it again at the offset. Only on a Sonus server with the playback library,
  // which honours timeOffset on these: an old server gets exactly what it got before (review 4 §2.8).
  const params = { id: track.id, format: 'opus', maxBitRate: 320 };
  if (serverHasRenditions && timeOffset >= 1) params.timeOffset = Math.floor(timeOffset);
  return { params, requestedTier: null };
}

/**
 * Returns true only when a track on a `sonusRenditions` server is KNOWN (from cached `getSonusRenditions` metadata)
 * to require a pending live transcode for `requestedTier`. Never returns true on legacy servers, on cache miss (to
 * avoid false-positive `timeOffset` before rendition metadata loads), on `original`, or on playable lossy originals
 * served directly (e.g. MP3 320 at `veryHigh`).
 */
export function isPendingLiveTranscodeState({
  track,
  requestedTier,
  renditions = null,
  serverHasRenditions = false,
  canPlayTrack = true,
}) {
  if (!track || !serverHasRenditions || !requestedTier || requestedTier === 'original') return false;
  if (!renditions) return false;
  const srcFmt = String(renditions.sourceFormat || track.suffix || '').trim().toLowerCase();
  const isUnplayableLossy = UNPLAYABLE_LOSSY.has(srcFmt);
  const reqLower = String(requestedTier).toLowerCase();
  const lookupTier = isUnplayableLossy && (reqLower === 'lossless' || reqLower === 'veryhigh') ? 'high' : requestedTier;
  const ready = (renditions.renditions ?? []).some(x => String(x.tier).toLowerCase() === lookupTier.toLowerCase());
  if (ready) return false;
  if (!renditions.sourceLossless && !isUnplayableLossy) {
    if (reqLower === 'lossless' || reqLower === 'veryhigh') return false;
    const targetKbps = TIER_KBPS[lookupTier] ?? 0;
    const srcBitRate = renditions.sourceBitRate || track.bitrate || 0;
    if (targetKbps > 0 && srcBitRate > 0 && srcBitRate <= targetKbps) return false;
  }
  if (canPlayTrack && reqLower === 'lossless') return false;
  return true;
}

/**
 * Computes the linear amplitude multiplier for loudness normalization.
 * Uses server-measured EBU R128 loudness when available (with true-peak clipping protection), falling back to
 * ReplayGain tags referenced to -18 LUFS when EBU R128 metadata is unavailable.
 * Whenever no valid peak value is available, positive boost is capped at 1.0 (attenuation-only) to prevent clipping.
 */
export function computeLoudnessGain({
  level = 'off',
  mode = 'album',
  loudness = null,
  rgAlbum = null,
  rgTrack = null,
  rgAlbumPeak = null,
  rgTrackPeak = null,
  allowBoost = true,
}) {
  const target = TARGET_LUFS[level];
  if (target == null) return 1;

  if (loudness) {
    const measured = mode === 'album' ? (loudness.albumLufs ?? loudness.trackLufs) : (loudness.trackLufs ?? loudness.albumLufs);
    const peak = mode === 'album' ? (loudness.albumPeak ?? loudness.trackPeak) : (loudness.trackPeak ?? loudness.albumPeak);
    if (typeof measured === 'number' && Number.isFinite(measured)) {
      let linear = 10 ** ((target - measured) / 20);
      const hasPeak = typeof peak === 'number' && Number.isFinite(peak) && peak > 0.0001;
      if (hasPeak && linear * peak > 1) {
        linear = 1 / peak;
      }
      const maxGain = allowBoost && hasPeak ? 4.0 : 1.0;
      return Math.max(0.05, Math.min(maxGain, linear));
    }
  }

  const rg = mode === 'album' ? (rgAlbum ?? rgTrack) : (rgTrack ?? rgAlbum);
  if (typeof rg === 'number' && Number.isFinite(rg)) {
    const rgPeak = mode === 'album' ? (rgAlbumPeak ?? rgTrackPeak) : (rgTrackPeak ?? rgAlbumPeak);
    const db = rg + (target - (-18));
    let linear = 10 ** (db / 20);
    const hasPeak = typeof rgPeak === 'number' && Number.isFinite(rgPeak) && rgPeak > 0.0001;
    if (hasPeak && linear * rgPeak > 1) {
      linear = 1 / rgPeak;
    }
    const maxGain = allowBoost && hasPeak ? 4.0 : 1.0;
    return Math.max(0.05, Math.min(maxGain, linear));
  }

  return 1;
}

/** Formats sample rate in kHz with minimal decimals (44100 -> "44.1 kHz", 96000 -> "96 kHz"). */
export function formatSampleRate(hz) {
  if (!hz || hz <= 0) return '';
  if (hz % 1000 === 0) return `${hz / 1000} kHz`;
  return `${Number((hz / 1000).toFixed(1))} kHz`;
}

/** Builds the concise playback-bar quality badge (e.g. "无损 · 96 kHz/24 位", "Opus 160", "MP3 320"). */
export function formatQualityBadge({ renditions = null, track = null, requestedTier = null, locale = 'zh-CN' }) {
  const en = locale === 'en';
  const build = (fmt, quality, sr, bd, br, codecHint) => {
    const f = String(fmt ?? '').trim().toLowerCase();
    const q = String(quality ?? '').trim();
    const lossless = q === 'lossless' || (bd > 0) || LOSSLESS_FORMATS.has(f);
    if (lossless) {
      const hiRes = bd > 16 || sr > 48000;
      const rate = formatSampleRate(sr);
      const bits = bd > 0 ? (en ? `${bd}-bit` : `${bd} 位`) : '';
      const detail = rate && bits ? `${rate}/${bits}` : (rate || bits);
      const label = en ? 'Lossless' : '无损';
      return { text: detail ? `${label} · ${detail}` : label, isLossless: true, isHiRes: hiRes };
    }
    if (f === 'opus') {
      const kbps = br > 0 ? br : q === 'veryHigh' ? 256 : q === 'high' ? 160 : q === 'normal' ? 96 : 0;
      return { text: kbps > 0 ? `Opus ${kbps}` : 'Opus', isLossless: false, isHiRes: false };
    }
    const codec = f === 'mp3' ? 'MP3'
      : (f === 'aac' || f === 'm4a') ? 'AAC'
        : (f === 'ogg' || f === 'oga' || f === 'vorbis') ? 'Vorbis'
          : (codecHint && codecHint !== '?') ? codecHint
            : f ? f.toUpperCase() : '';
    if (!codec) return { text: '', isLossless: false, isHiRes: false };
    return { text: br > 0 ? `${codec} ${br}` : codec, isLossless: false, isHiRes: false };
  };

  const srcFmt = String(renditions?.sourceFormat || track?.suffix || '').trim().toLowerCase();
  const isUnplayable = LEGACY_TRANSCODED.has(srcFmt);
  const isUnplayableLossy = UNPLAYABLE_LOSSY.has(srcFmt);

  if (requestedTier && requestedTier !== 'original') {
    const reqLower = requestedTier.toLowerCase();
    // Unplayable lossy originals (WMA/MPC) map lossless/veryHigh requests to the `high` (Opus 160) tier on the server.
    const lookupTier = isUnplayableLossy && (reqLower === 'lossless' || reqLower === 'veryhigh') ? 'high' : requestedTier;
    const readyList = renditions?.renditions ?? [];
    const r = readyList.find(x => String(x.tier).toLowerCase() === lookupTier.toLowerCase());
    if (r) return build(r.format, r.tier, r.sampleRate || 0, r.bitDepth || 0, r.bitRate || 0);

    // Rendition not ready yet (or catalog not fetched yet): mirror server pending-fallback behavior.
    const lookupKbps = TIER_KBPS[lookupTier] ?? 0;
    if (isUnplayable) {
      const kbps = lookupKbps > 0 ? lookupKbps : 320;
      return build('opus', 'transcode', 48000, 0, kbps);
    }
    const srcLossless = renditions ? !!renditions.sourceLossless : (track ? (track.bitDepth > 0 || LOSSLESS_FORMATS.has(srcFmt)) : false);
    const srcBitRate = renditions?.sourceBitRate || track?.bitrate || 0;
    const lookupLower = lookupTier.toLowerCase();
    // Playable lossy originals (e.g. MP3 320, AAC 256) are served directly at lossless and veryHigh (stream.rs:198-203).
    if (!srcLossless && !isUnplayableLossy && (lookupLower === 'lossless' || lookupLower === 'veryhigh')) {
      const fmt = renditions?.sourceFormat || track?.suffix || track?.codec || '';
      const sr = renditions?.sourceSampleRate || track?.sampleRate || 0;
      const bd = renditions?.sourceBitDepth || track?.bitDepth || 0;
      return build(fmt, 'original', sr, bd, srcBitRate, track?.codec);
    }
    if (lookupKbps > 0 && (srcLossless || srcBitRate <= 0 || srcBitRate > lookupKbps)) {
      return build('opus', 'transcode', 48000, 0, lookupKbps);
    }
    if (!srcLossless && renditions?.sourceFormat) {
      return build(renditions.sourceFormat, 'original', renditions.sourceSampleRate || 0, renditions.sourceBitDepth || 0, renditions.sourceBitRate || 0);
    }
  }

  if (!track) return { text: '', isLossless: false, isHiRes: false };
  if (!requestedTier && isUnplayable) {
    return { text: 'Opus 320', isLossless: false, isHiRes: false };
  }
  const fmt = track.suffix || track.codec || '';
  return build(fmt, track.bitDepth > 0 ? 'lossless' : 'original', track.sampleRate || 0, track.bitDepth || 0, track.bitrate || 0, track.codec);
}
