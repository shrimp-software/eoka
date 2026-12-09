
// WebGL vendor/renderer (gated by `Stealth::fingerprint_spoofing`). A real
// GPU that fits the claimed platform is reported as is: its name then agrees
// with everything else the GPU reports (limits, extensions, pixels). Only a
// software rasterizer, or a GPU the claimed platform could not have, is
// replaced.
const _eoka_glSoftware = /SwiftShader|llvmpipe|softpipe|Software|Basic Render/i;
const _eoka_glFitsPlatform = (renderer) => {
    const platform = '__EOKA_PLATFORM__';
    if (platform.startsWith('Mac')) {
        return /^ANGLE \((Apple|Intel Inc\.|AMD|ATI Technologies Inc\.),/.test(renderer) && !/Direct3D|D3D1[12]|Mesa|Vulkan/.test(renderer);
    }
    if (platform.startsWith('Win')) return /Direct3D|D3D1[12]/.test(renderer);
    return !/Direct3D|D3D1[12]|ANGLE \(Apple/.test(renderer);
};
for (const name of ['WebGLRenderingContext', 'WebGL2RenderingContext']) {
    if (typeof globalThis[name] === 'undefined') continue;
    _eoka_patchMethod(globalThis[name].prototype, 'getParameter', (original) => function(...args) {
        // The native call keeps receiver checks and GL error state.
        const value = original.apply(this, args);
        // null: the debug extension is off and Chrome refused the enum.
        if ((args[0] !== 37445 && args[0] !== 37446) || value === null) return value;
        const renderer = args[0] === 37446 ? value : original.call(this, 37446);
        if (typeof renderer === 'string' && !_eoka_glSoftware.test(renderer) && _eoka_glFitsPlatform(renderer)) {
            return value;
        }
        return args[0] === 37445 ? '__EOKA_WEBGL_VENDOR__' : '__EOKA_WEBGL_RENDERER__';
    });
}
