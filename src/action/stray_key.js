// Keeps the next press of `key` from whatever else has got the focus by then.
// The look that allows a character is a round trip old when its keys reach a
// distant page, and the page may move the focus meanwhile, even between the
// press and the text it types. Any other key but a modifier ends the watch,
// and so does the next look, unless the key is `underWay`: that look may
// overtake it, and is asked again once the key has come. `nth` numbers the key
// in the text, for `UNWATCH`.
const watchKey = (el, key, underWay = false, nth = 0) => {
    if (underWay && globalThis.eokaKey?.waiting) return;
    globalThis.eokaKey?.stop();
    if (!key) return;
    const view = el.ownerDocument.defaultView;
    const until = performance.now() + 3000;
    let pressed = false;
    const check = (event) => {
        if (!event.isTrusted || ['Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) return;
        if (event.type === 'keyup') {
            // A page that types the text itself lets no keypress come.
            if (pressed && event.key === key) stop();
            return;
        }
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
        watch.waiting = false;
        for (const type of ['keydown', 'keypress', 'keyup']) view.removeEventListener(type, check, true);
    };
    for (const type of ['keydown', 'keypress', 'keyup']) view.addEventListener(type, check, true);
    const watch = { waiting: true, stop, nth };
    globalThis.eokaKey = watch;
};
