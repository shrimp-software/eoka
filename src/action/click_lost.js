function() {
    // Resolves at the next release with whether the page took this element out
    // while the button was down and put another like it in its place, so that
    // no click event follows. One that goes with the press itself, as in a list
    // that acts on `mousedown`, has done its work.
    // An iframe keeps the events to itself.
    const view = this.ownerDocument.defaultView;
    if (!view || /^i?frame$/.test(this.localName)) return false;
    const name = this.localName, style = this.getAttribute('class');
    const alike = event => event.composedPath()
        .some(node => node.localName === name && node.getAttribute('class') === style);
    // After every listener of the event at hand, and a click that follows it.
    const next = act => {
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = () => { port1.close(); act(); };
        port2.postMessage(null);
    };
    return new Promise(resolve => {
        let pressed = false, clicked = false;
        const press = event => {
            if (event.isTrusted) next(() => { pressed = this.isConnected; });
        };
        const click = event => { clicked ||= event.isTrusted && alike(event); };
        const release = event => {
            if (!event.isTrusted) return;
            view.removeEventListener('mousedown', press, true);
            view.removeEventListener('mouseup', release, true);
            if (!pressed || this.isConnected || !alike(event)) {
                resolve(false);
                return;
            }
            view.addEventListener('click', click, true);
            next(() => {
                view.removeEventListener('click', click, true);
                resolve(!clicked);
            });
        };
        view.addEventListener('mousedown', press, true);
        view.addEventListener('mouseup', release, true);
    });
}
