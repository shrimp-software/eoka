// EXPERIMENT: headless Linux Chrome's layout map has IntlYen (49 keys); a US
// X11 layout has 48. Hide IntlYen when IntlRo is absent (a JIS layout has both).
if (typeof KeyboardLayoutMap !== 'undefined') {
    const hide = (m, orig) => _eoka_apply(orig.has, m, ['IntlYen']) && !_eoka_apply(orig.has, m, ['IntlRo']);
    const P = KeyboardLayoutMap.prototype;
    const orig = { has: P.has, get: P.get };
    _eoka_patchGetter(P, 'size', (original) => function() {
        const n = _eoka_apply(original, this, []);
        return hide(this, orig) ? n - 1 : n;
    });
    _eoka_patchMethod(P, 'has', (original) => function(...args) {
        if (args[0] === 'IntlYen' && hide(this, orig)) return false;
        return _eoka_apply(original, this, args);
    });
    _eoka_patchMethod(P, 'get', (original) => function(...args) {
        if (args[0] === 'IntlYen' && hide(this, orig)) return undefined;
        return _eoka_apply(original, this, args);
    });
}
