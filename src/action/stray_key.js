// Keeps the next press of `key` from whatever else has got the focus by then.
// The look that allows a character is a round trip old when its keys reach a
// distant page, and the page may move the focus meanwhile. Any key but a
// modifier ends the watch, and so does the next look.
const watchKey = (el, key) => {
    globalThis.eokaKey?.stop();
    if (!key) return;
    const view = el.ownerDocument.defaultView;
    const until = performance.now() + 3000;
    const check = (event) => {
        if (!event.isTrusted || ['Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) return;
        stop();
        if (event.key !== key || performance.now() > until || focused(el) !== false) return;
        event.preventDefault();
        event.stopImmediatePropagation();
    };
    const stop = () => view.removeEventListener('keydown', check, true);
    view.addEventListener('keydown', check, true);
    globalThis.eokaKey = { stop };
};
