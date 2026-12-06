// Navigator values from the fingerprint. The same script runs in pages
// (Navigator) and dedicated workers (WorkerNavigator), so a worker never
// contradicts its page. Only members the interface really has are replaced:
// `deviceMemory` is [SecureContext] and missing on http pages, and workers
// have no `maxTouchPoints`. `vendor` is "Google Inc." natively, so it stays.
const _eoka_Navigator = typeof Navigator !== 'undefined' ? Navigator
    : typeof WorkerNavigator !== 'undefined' ? WorkerNavigator : null;
if (_eoka_Navigator) {
    // Native `navigator.languages` returns the same frozen array on every read.
    const _eoka_languages = Object.freeze(__EOKA_LANGUAGES__);
    const navProps = {
        languages: () => _eoka_languages,
        language: () => '__EOKA_LANGUAGE__',
        platform: () => '__EOKA_PLATFORM__',
        deviceMemory: () => __EOKA_MEM__,
        maxTouchPoints: () => 0
    };
    for (const [prop, value] of Object.entries(navProps)) {
        if (prop in _eoka_Navigator.prototype) {
            _eoka_patchGetter(_eoka_Navigator.prototype, prop, () => value);
        }
    }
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
