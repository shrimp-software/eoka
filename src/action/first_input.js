// Whether a script that may handle input to this document has yet to run, or
// the page has yet to be on the screen. Input that comes before the scripts
// reaches no handler, and a framework that takes over server-rendered controls
// drops it. Chrome itself drops a press that comes before the first paint,
// which is late where the graphics process is slow to start.
function scriptsPending() {
    // Longest wait for one document, from the first look, and how long after
    // its load a preloaded module still counts as one the page is starting.
    const LIMIT = 5000;
    // How long the imports of an async module may take while an image keeps
    // the document from finishing: nothing else tells that they are here.
    const IMPORTS = 500;
    const first = globalThis.__eoka_first_input ??= {at: performance.now(), ready: false};
    // Chrome draws this many frames without a paint only if the page is empty.
    const FRAMES = 10;
    const unpainted = () => {
        // A frame out of view paints nothing, and a hidden tab draws no frames.
        if (window !== top || document.visibilityState !== 'visible') return false;
        if (first.frames >= FRAMES || performance.getEntriesByType('paint').length) return false;
        if (first.frames === undefined) {
            first.frames = 0;
            const count = () => {
                if (++first.frames < FRAMES) requestAnimationFrame(count);
            };
            requestAnimationFrame(count);
        }
        return true;
    };
    const pending = () => {
        if (unpainted()) return true;
        const {domContentLoadedEventEnd, loadEventEnd} = performance.timing;
        const complete = document.readyState === 'complete';
        if (complete && Date.now() - loadEventEnd > LIMIT) return false;
        // Not parsed yet, or deferred and module scripts still have to run.
        if (!complete && !domContentLoadedEventEnd) return true;
        const entries = performance.getEntriesByType('resource');
        // Chrome lists 250 by default, so a script may have come unlisted.
        if (entries.length >= 250) return false;
        const arrived = new Map(entries.map(e => [e.name, e.responseEnd]));
        const web = url => /^https?:/.test(url);
        for (const link of document.querySelectorAll('link[rel~="modulepreload" i]')) {
            if (web(link.href) && !arrived.has(link.href) && matchMedia(link.media).matches) return true;
        }
        if (complete) return false;
        // Only async scripts are left. Those of other sites (ads, analytics)
        // are not waited for, unless the page has its styles from there too.
        const site = host => host.split('.').slice(-2).join('.');
        const home = site(new URL(document.baseURI).hostname);
        const styles = new Set(Array.from(document.querySelectorAll('link[rel~="stylesheet" i]'), l => web(l.href) && new URL(l.href).origin));
        const type = /^(module|(text|application)\/(x-)?(java|ecma)script)?$/i;
        for (const script of document.querySelectorAll('script[src]')) {
            if (!script.async || script.noModule || !web(script.src) || !type.test(script.type)) continue;
            const {hostname, origin} = new URL(script.src);
            const module = /^module$/i.test(script.type);
            if (!module && site(hostname) !== home && !styles.has(origin)) continue;
            if (!arrived.has(script.src)) return true;
            if (module) {
                const image = Array.from(document.querySelectorAll('img')).some(i => !i.complete && i.loading !== 'lazy');
                if (!image || performance.now() - arrived.get(script.src) < IMPORTS) return true;
            }
        }
        return false;
    };
    try {
        first.ready ||= performance.now() - first.at > LIMIT || !pending();
    } catch {
        first.ready = true;
    }
    return !first.ready;
}
