function() {
    // Counts what the page does in this node's document, split at the first
    // trusted pointer or key press: mutations before it show how busy the
    // page already was, those after it are what the input may have caused.
    const doc = this.ownerDocument;
    const state = { pressed: false, before: 0, after: 0, input: 0, submit: 0 };
    const press = event => { if (event.isTrusted) state.pressed = true; };
    const input = event => { if (state.pressed && event.isTrusted) state.input++; };
    const submit = () => { if (state.pressed) state.submit++; };
    const tally = count => { if (state.pressed) state.after += count; else state.before += count; };
    const observer = new MutationObserver(records => tally(records.length));
    observer.observe(doc, { subtree: true, childList: true, attributes: true, characterData: true });
    const presses = ['pointerdown', 'mousedown', 'keydown'];
    for (const type of presses) doc.addEventListener(type, press, true);
    doc.addEventListener('input', input, true);
    doc.addEventListener('change', input, true);
    doc.addEventListener('submit', submit, true);
    globalThis.__eoka_timers = (globalThis.__eoka_timers || 0) + 1;
    const timer = setTimeout(() => state.dispose(), 30000);
    state.flush = () => tally(observer.takeRecords().length);
    state.dispose = () => {
        clearTimeout(timer);
        observer.disconnect();
        for (const type of presses) doc.removeEventListener(type, press, true);
        doc.removeEventListener('input', input, true);
        doc.removeEventListener('change', input, true);
        doc.removeEventListener('submit', submit, true);
    };
    return state;
}
