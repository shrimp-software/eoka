function(wanted) {
    // What this select holds once the page has handled the `change` that chose
    // `wanted`; see `choice.js`. A page that submits the form for it may be
    // gone, with every task it had left, before it is asked, so that is read as
    // the event ends: by the last listener of all, added while the event is
    // under way. What was chosen is read as the event begins, because a menu
    // goes back to its first option while the page handles it: at the window,
    // before any handler of the page on the way. One that was there first may
    // have set the list back already. Chrome sends no event for the option that
    // the list had before, so then that is the sign.
    globalThis.__eoka_choice?.stop(null);
    return new Promise(done => {
        const watch = globalThis.__eoka_choice = { picked: false, stop: null };
        const before = chosenKeys(this)[0], types = ['input', 'change'];
        let top;
        const chosen = event => {
            if (event.isTrusted && event.composedPath().includes(this) && [wanted, before].includes(chosenKeys(this)[0])) watch.picked = true;
        };
        watch.stop = answer => {
            for (const type of types) {
                window.removeEventListener(type, chosen, true);
                this.removeEventListener(type, begun, true);
            }
            top?.removeEventListener('change', ended);
            done(answer);
        };
        const ended = () => watch.stop(choice(this, watch.picked));
        const begun = event => {
            chosen(event);
            if (event.type !== 'change' || !watch.picked || top) return;
            top = event.composedPath().at(-1);
            top.addEventListener('change', ended);
        };
        for (const type of types) {
            window.addEventListener(type, chosen, true);
            this.addEventListener(type, begun, true);
        }
    });
}
