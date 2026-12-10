// WebGL vendor/renderer (gated by `Stealth::fingerprint_spoofing`). A real
// GPU that fits the claimed platform is reported as is: its name then agrees
// with everything else the GPU reports (limits, extensions, pixels). Only a
// software rasterizer, or a GPU the claimed platform could not have, is
// replaced. Matching uses the cached native `RegExp.prototype.exec`, so a
// page that hooks `test` or `exec` sees no calls.
const _eoka_exec = RegExp.prototype.exec;
const _eoka_matches = (re, text) => _eoka_apply(_eoka_exec, re, [text]) !== null;
const _eoka_glSoftware = /SwiftShader|llvmpipe|softpipe|Software|Basic Render/i;
const [_eoka_glNeeds, _eoka_glRefuses] = '__EOKA_PLATFORM__'.startsWith('Mac')
    ? [/^ANGLE \((Apple|Intel Inc\.|AMD|ATI Technologies Inc\.),/, /Direct3D|D3D1[12]|Mesa|Vulkan/]
    : '__EOKA_PLATFORM__'.startsWith('Win')
        ? [/Direct3D|D3D1[12]/, null]
        : [null, /Direct3D|D3D1[12]|ANGLE \(Apple/];
const _eoka_glFitsPlatform = (renderer) =>
    (_eoka_glNeeds === null || _eoka_matches(_eoka_glNeeds, renderer))
    && (_eoka_glRefuses === null || !_eoka_matches(_eoka_glRefuses, renderer));
for (const name of ['WebGLRenderingContext', 'WebGL2RenderingContext']) {
    if (typeof globalThis[name] === 'undefined') continue;
    _eoka_patchMethod(globalThis[name].prototype, 'getParameter', (original) => function(...args) {
        // The native call keeps receiver checks and GL error state.
        const value = _eoka_apply(original, this, args);
        // null: the debug extension is off and Chrome refused the enum.
        if ((args[0] !== 37445 && args[0] !== 37446) || value === null) return value;
        const renderer = args[0] === 37446 ? value : _eoka_apply(original, this, [37446]);
        if (typeof renderer === 'string' && !_eoka_matches(_eoka_glSoftware, renderer) && _eoka_glFitsPlatform(renderer)) {
            return value;
        }
        return args[0] === 37445 ? '__EOKA_WEBGL_VENDOR__' : '__EOKA_WEBGL_RENDERER__';
    });
}
