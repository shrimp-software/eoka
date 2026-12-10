// The work area of a desktop: a screen that reports its whole surface as
// available has no panel, which marks a headless or kiosk session. Viewport
// emulation (and headless) report exactly that, so the claimed platform's
// panel (`__EOKA_WORK_AREA__`: top and bottom insets) is taken out of it.
// A screen that already reports a smaller work area (a real desktop) is
// left alone.
if (typeof Screen !== 'undefined') {
    const [top, bottom] = __EOKA_WORK_AREA__;
    const height = _eoka_getOwn(Screen.prototype, 'height').get;
    const availHeight = _eoka_getOwn(Screen.prototype, 'availHeight').get;
    const full = (screen) => _eoka_apply(availHeight, screen, []) === _eoka_apply(height, screen, []);
    _eoka_patchGetter(Screen.prototype, 'availHeight', (native) => function() {
        const value = _eoka_apply(native, this, []);
        return full(this) ? value - top - bottom : value;
    });
    _eoka_patchGetter(Screen.prototype, 'availTop', (native) => function() {
        const value = _eoka_apply(native, this, []);
        return full(this) && value === 0 ? top : value;
    });
}
