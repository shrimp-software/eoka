// `navigator.languages`/`language` from the fingerprint. The same script runs
// in pages (Navigator) and dedicated workers (WorkerNavigator), so a worker
// never contradicts its page. Platform, user agent and client hints come from
// `Emulation.setUserAgentOverride`, and every other navigator value is the
// host's own, which is what a page can measure anyway.
const _eoka_Navigator = typeof Navigator !== 'undefined' ? Navigator
    : typeof WorkerNavigator !== 'undefined' ? WorkerNavigator : null;
if (_eoka_Navigator) {
    // Native `navigator.languages` returns the same frozen array on every read.
    const _eoka_languages = Object.freeze(__EOKA_LANGUAGES__);
    _eoka_patchGetter(_eoka_Navigator.prototype, 'languages', () => () => _eoka_languages);
    _eoka_patchGetter(_eoka_Navigator.prototype, 'language', () => () => '__EOKA_LANGUAGE__');
}

// `navigator.cookieEnabled` stays native unless it reports false while a
// cookie write succeeds, as some embedded/automation contexts do. Workers
// have neither `cookieEnabled` nor `document`.
try {
    if (typeof document !== 'undefined' && navigator.cookieEnabled === false) {
        const probe = '__eoka_cookie_probe__';
        document.cookie = probe + '=1; path=/';
        if (document.cookie.indexOf(probe) !== -1) {
            _eoka_patchGetter(Navigator.prototype, 'cookieEnabled', () => () => true);
        }
        document.cookie = probe + '=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/';
    }
} catch(e) {}
