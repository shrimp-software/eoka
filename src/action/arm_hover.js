function(by) {
    // An observer whose `seen` turns true on the first trusted `mousemove` or
    // `mouseover` at the target, its label or, for a press that may land there,
    // what its widget draws over it; `dispose` (or 30s) removes it. It listens
    // at the target's root node: outside a shadow root an event names the
    // shadow host instead of the target.
    const { hit, taker } = spot(this, by, true);
    const drawn = taker === 'field' ? hit.parentElement : null;
    const root = this.getRootNode();
    const state = { seen: false };
    const handler = e => {
        if (!e.isTrusted || !e.composedPath().some(n => n === this || n === drawn || (n.localName === 'label' && n.control === this))) return;
        state.seen = true;
        state.dispose();
    };
    globalThis.__eoka_timers = (globalThis.__eoka_timers || 0) + 1;
    const timer = setTimeout(() => state.dispose(), 30000);
    state.dispose = () => {
        clearTimeout(timer);
        root.removeEventListener('mousemove', handler, true);
        root.removeEventListener('mouseover', handler, true);
    };
    root.addEventListener('mousemove', handler, true);
    root.addEventListener('mouseover', handler, true);
    return state;
}
