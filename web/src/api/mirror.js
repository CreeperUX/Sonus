// Give the browser only the authenticated Subsonic URL. Each GET (including Range) or HEAD goes through
// the server for its own redirect; never reuse the other method's signature, or add auth to a Location.
// The final flag doubles as the retry budget. Use src, NEVER currentSrc or a response/error URL.
export function directMediaUrl(src) {
  return src?.endsWith('&sonusMirror=1') ? `${src.slice(0, -1)}0` : null;
}

// The kit owns the lazy <img>s (including track thumbnails). Catch the first error before its handlers
// discard the image; on a second error leave the kit to show its usual placeholder.
export function retryCover(event) {
  const img = event.target;
  if (img?.tagName !== 'IMG') return;
  const direct = directMediaUrl(img.getAttribute('src'));
  if (!direct || !new URL(direct, document.baseURI).pathname.endsWith('/rest/getCoverArt.view')) return;
  event.stopImmediatePropagation();
  img.src = direct;
}

// Detached images (canvas colours, mosaics and system artwork) don't reach the DOM capture listener.
export function readCover(src) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.crossOrigin = 'anonymous'; img.decoding = 'async';
    img.onload = () => resolve(img);
    img.onerror = () => {
      const direct = directMediaUrl(img.getAttribute('src'));
      if (direct) img.src = direct;
      else reject(new Error('无法读取封面。'));
    };
    img.src = src;
  });
}
