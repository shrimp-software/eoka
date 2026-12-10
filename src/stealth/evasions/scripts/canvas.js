// Canvas noise (gated by `Stealth::fingerprint_noise`). Each opaque pixel's
// red channel flips one bit chosen by its position on the canvas, so a pixel
// reads the same through any `getImageData` rectangle and through an export.
// HTML and offscreen canvases get the same noise, in pages and in workers, so
// a worker's canvas agrees with the page's. Everything the noise calls is
// cached here: a page that hooks `drawImage` sees no extra calls.
const _eoka_imageData = _eoka_getOwn(ImageData.prototype, 'data').get;
const _eoka_imageWidth = _eoka_getOwn(ImageData.prototype, 'width').get;
const _eoka_noisePixels = (img, left, top) => {
    const data = _eoka_apply(_eoka_imageData, img, []), width = _eoka_apply(_eoka_imageWidth, img, []);
    const seed = (__EOKA_NOISE_SEED__ >>> 0) || 1;
    for (let i = 0; i < data.length; i += 4) {
        const p = i >> 2;
        // Partially transparent RGB is quantized by the canvas backing store.
        // Leave it alone so exporting cannot change the readback noise.
        if (data[i + 3] === 255) data[i] ^= _eoka_noiseBit(seed, left + (p % width), top + ((p / width) | 0));
    }
    return img;
};
const _eoka_createElement = typeof Document !== 'undefined' ? Document.prototype.createElement : null;
const _eoka_canvasKinds = [
    ['HTMLCanvasElement', 'CanvasRenderingContext2D', ['toDataURL', 'toBlob'], (w, h) => {
        const c = _eoka_apply(_eoka_createElement, document, ['canvas']);
        _eoka_apply(_eoka_getOwn(HTMLCanvasElement.prototype, 'width').set, c, [w]);
        _eoka_apply(_eoka_getOwn(HTMLCanvasElement.prototype, 'height').set, c, [h]);
        return c;
    }],
    ['OffscreenCanvas', 'OffscreenCanvasRenderingContext2D', ['convertToBlob'], (w, h) => new OffscreenCanvas(w, h)],
];
for (const [canvasName, contextName, exports, blank] of _eoka_canvasKinds) {
    const Canvas = globalThis[canvasName], Context = globalThis[contextName];
    if (typeof Canvas !== 'function' || typeof Context !== 'function') continue;
    const native = {
        width: _eoka_getOwn(Canvas.prototype, 'width').get,
        height: _eoka_getOwn(Canvas.prototype, 'height').get,
        getContext: Canvas.prototype.getContext,
        drawImage: Context.prototype.drawImage,
        getImageData: Context.prototype.getImageData,
        putImageData: Context.prototype.putImageData,
    };
    // A noised copy of `canvas`, or `canvas` itself when it cannot be read,
    // so native export failures (tainted, detached) still throw natively.
    const noisedCopy = (canvas) => {
        let w, h;
        try {
            w = _eoka_apply(native.width, canvas, []) | 0;
            h = _eoka_apply(native.height, canvas, []) | 0;
        } catch (_) {
            return canvas;
        }
        if (w <= 0 || h <= 0) return canvas;
        try {
            const tmp = blank(w, h);
            const tctx = _eoka_apply(native.getContext, tmp, ['2d']);
            _eoka_apply(native.drawImage, tctx, [canvas, 0, 0]);
            const img = _eoka_apply(native.getImageData, tctx, [0, 0, w, h]);
            _eoka_apply(native.putImageData, tctx, [_eoka_noisePixels(img, 0, 0), 0, 0]);
            return tmp;
        } catch (_) {
            return canvas;
        }
    };
    for (const name of exports) {
        _eoka_patchMethod(Canvas.prototype, name, (original) => function(...args) {
            // A foreign receiver throws here, natively, rather than inside
            // the export, where `convertToBlob` would reject with a stack
            // made while eoka's frames ran.
            _eoka_apply(native.width, this, []);
            return _eoka_apply(original, noisedCopy(this), args);
        }, name === 'convertToBlob');
    }
    _eoka_patchMethod(Context.prototype, 'getImageData', (original) => function(...args) {
        const img = _eoka_apply(original, this, args);
        // A negative width or height reads the rectangle on the other side
        // of (sx, sy); the result's rows still run left to right, top down.
        // Chrome converted the arguments once already; converting an object
        // again would call its `valueOf` a second time, so only numbers count.
        const n = (v) => typeof v === 'number' ? v | 0 : 0;
        const sx = n(args[0]), sy = n(args[1]), sw = n(args[2]), sh = n(args[3]);
        return _eoka_noisePixels(img, sw < 0 ? sx + sw : sx, sh < 0 ? sy + sh : sy);
    });
}
