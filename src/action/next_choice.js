function(wanted) {
    // What this select holds once the page has handled the `change` that chose
    // `wanted`; see `choice.js`. A page that submits the form for it may be
    // gone, with every task it had left, before it is asked, so that is read as
    // the event ends: by the last listener of all, added while the event is
    // under way. What was chosen is read as the event begins, because a menu
    // goes back to its first option while the page handles it.
    globalThis.__eoka_choice?.stop(null);
    return new Promise(done => {
        const watch = globalThis.__eoka_choice = { picked: false, stop: null };
        let top;
        watch.stop = answer => {
            for (const type of ['input', 'change']) this.removeEventListener(type, begun, true);
            top?.removeEventListener('change', ended);
            done(answer);
        };
        const ended = () => watch.stop(choice(this, watch.picked));
        const begun = event => {
            if (event.isTrusted && this.value === wanted) watch.picked = true;
            if (event.type !== 'change' || !watch.picked || top) return;
            top = event.composedPath().at(-1);
            top.addEventListener('change', ended);
        };
        for (const type of ['input', 'change']) this.addEventListener(type, begun, true);
    });
}
