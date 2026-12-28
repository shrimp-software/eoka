function() {
    // Counts what the page does in this node's document, split at the first
    // trusted pointer or key press: mutations before it show how busy the
    // page already was, those after it are what the input may have caused.
    const doc = this.ownerDocument;
    const state = { pressed: false, before: 0, after: 0, input: 0, submit: 0 };
    let pressedOn = null;
    const press = event => {
        if (!event.isTrusted) return;
        state.pressed = true;
        pressedOn = event.composedPath()[0];
    };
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
    // Chrome numbers a document's timers in one sequence, and its animation
    // frame requests in another, for all worlds: a number that moved on, but
    // for eoka's own, means that the page has scheduled something.
    let framesAsked = 0;
    const scheduled = () => {
        globalThis.__eoka_timers++;
        framesAsked++;
        const id = setTimeout(() => {});
        clearTimeout(id);
        const frame = requestAnimationFrame(() => {});
        cancelAnimationFrame(frame);
        return `${id - globalThis.__eoka_timers} ${frame - framesAsked}`;
    };
    const scheduledBefore = scheduled();
    // Idle callbacks run once no other task waits, such as the rendering a
    // framework posts to itself. Asked for at the first look after the input.
    let idle = null;
    state.quiet = () => {
        if (!state.pressed) return false;
        if (idle === null) {
            idle = false;
            requestIdleCallback(() => { idle = true; });
        }
        return idle && scheduled() === scheduledBefore;
    };
    // Whether the press went into a text field, which now has the focus, and
    // which does not say that it opens something.
    state.field = () => {
        let active = doc.activeElement;
        while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
        return !!active?.contains(pressedOn)
            && active.matches(':read-write:not([role="combobox"],[aria-haspopup],[aria-expanded],[list])');
    };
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
