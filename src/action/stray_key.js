// Keeps the next press of `key` from whatever else has got the focus by then.
// The look that allows a character is a round trip old when its keys reach a
// distant page, and the page may move the focus meanwhile, even between the
// press and the text it types. Any other key but a modifier ends the watch,
// and so does the next look.
const watchKey = (el, key) => {
    globalThis.eokaKey?.stop();
    if (!key) return;
    const view = el.ownerDocument.defaultView;
    const until = performance.now() + 3000;
    let pressed = false;
    const check = (event) => {
        if (!event.isTrusted || ['Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) return;
        const its = event.key === key && performance.now() <= until && pressed === (event.type === 'keypress');
        if (its && !pressed && focused(el) !== false) {
            pressed = true;
            return;
        }
        stop();
        if (!its || focused(el) !== false) return;
        event.preventDefault();
        event.stopImmediatePropagation();
    };
    const stop = () => {
        for (const type of ['keydown', 'keypress']) view.removeEventListener(type, check, true);
    };
    for (const type of ['keydown', 'keypress']) view.addEventListener(type, check, true);
    globalThis.eokaKey = { stop };
};
