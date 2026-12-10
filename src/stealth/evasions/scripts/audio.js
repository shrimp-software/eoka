// Audio noise (gated by `Stealth::fingerprint_noise`): deterministic, applied
// once per channel buffer.
const _eoka_audioSeen = new WeakMap();
const _eoka_typedLength = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Float32Array.prototype), 'length').get;
_eoka_patchMethod(AudioBuffer.prototype, 'getChannelData', (original) => function(...args) {
    const d = _eoka_apply(original, this, args);
    if (!_eoka_mapHas(_eoka_audioSeen, d)) {
        let s = ((__EOKA_NOISE_SEED__ >>> 0) ^ ((typeof args[0] === 'number' ? args[0] : 0) >>> 0)) >>> 0 || 1;
        const length = _eoka_apply(_eoka_typedLength, d, []);
        for (let i = 0; i < length; i += 100) {
            s = _eoka_lcg(s);
            d[i] += (s / 4294967296 - 0.5) * 0.0001;
        }
        _eoka_mapSet(_eoka_audioSeen, d, true);
    }
    return d;
});
