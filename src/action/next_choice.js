function(wanted, patience) {
    // What this select holds once the page has handled the `change` that chose
    // `wanted`; see `choice.js`. A page that submits the form for it may be
    // gone, with every task it had left, before it is asked, so that is read as
    // the event ends: by the last listener of all, added while the event is
    // under way. What was chosen is read as the event begins, because a menu
    // goes back to its first option while the page handles it: at the window,
    // before any handler of the page on the way. One that was there first may
    // have set the list back already. Chrome sends no event for the option that
    // the list had before, so then that is the sign.
    //
    // A popup closes once another window comes to the front, on the option that
    // it is on, and no longer keeps its keys from the page: each arrow would then
    // choose an option. So for `patience` ms at most, keys that arrive while the
    // list is closed are dropped, and an option that is not wanted is taken back
    // before the page hears of it.
    globalThis.__eoka_choice?.stop(null);
    return new Promise(done => {
        const watch = globalThis.__eoka_choice = { picked: false, stop: null };
        const before = chosenKeys(this)[0], types = ['input', 'change'], strays = ['keydown', 'keyup'];
        const until = performance.now() + patience;
        let top;
        const drop = event => {
            event.preventDefault();
            event.stopImmediatePropagation();
        };
        const stray = event => {
            if (event.isTrusted && event.timeStamp < until && !this.matches(':open')) drop(event);
        };
        const chosen = event => {
            if (!event.isTrusted || !event.composedPath().includes(this)) return;
            if ([wanted, before].includes(chosenKeys(this)[0])) {
                watch.picked = true;
            } else if (event.timeStamp < until) {
                drop(event);
                if (event.type !== 'change') return;
                for (const [option, key] of optionKeys(this)) if (key === before) option.selected = true;
            }
        };
        watch.stop = answer => {
            // Keys may still be on their way after the event: null ends that too.
            if (answer === null) for (const type of strays) window.removeEventListener(type, stray, true);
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
        for (const type of strays) window.addEventListener(type, stray, true);
        for (const type of types) {
            window.addEventListener(type, chosen, true);
            this.addEventListener(type, begun, true);
        }
    });
}
