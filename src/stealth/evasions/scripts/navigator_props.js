// `navigator.languages`/`language` from the fingerprint. The same script runs
// in pages (Navigator) and dedicated workers (WorkerNavigator), so a worker
// never contradicts its page. Platform, user agent and client hints come from
// `Emulation.setUserAgentOverride`, and every other navigator value is the
// host's own, which is what a page can measure anyway.
const _eoka_Navigator = typeof Navigator !== 'undefined' ? Navigator
    : typeof WorkerNavigator !== 'undefined' ? WorkerNavigator : null;
if (_eoka_Navigator) {
    // Only where Chrome reports other languages: a launch passes the
    // identity's to Chrome itself, and a replaced getter is a tell
    // (Nordstrom flagged it).
    const _eoka_languages = Object.freeze(__EOKA_LANGUAGES__);
    const native = navigator.languages;
    const same = native.length === _eoka_languages.length
        && _eoka_languages.every((language, i) => native[i] === language);
    if (!same) {
        // Native `navigator.languages` returns the same frozen array on every read.
        _eoka_patchGetter(_eoka_Navigator.prototype, 'languages', () => () => _eoka_languages);
    }
    if (navigator.language !== __EOKA_LANGUAGE__) {
        _eoka_patchGetter(_eoka_Navigator.prototype, 'language', () => () => __EOKA_LANGUAGE__);
    }
}
