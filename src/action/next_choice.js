function() {
    // The values this select holds once the page has handled its next `change`.
    // A page that submits the form for it may be gone, with every task it had
    // left, before it is asked, so they are read as the event ends: by the last
    // listener of all, added while the event is under way.
    return new Promise(done => {
        let top;
        const stop = choice => {
            this.removeEventListener('change', begun, true);
            top?.removeEventListener('change', ended);
            delete globalThis.__eoka_choice;
            done(choice);
        };
        const ended = () => stop(Array.from(this.selectedOptions, o => o.value));
        const begun = event => {
            top = event.composedPath().at(-1);
            top.addEventListener('change', ended);
        };
        globalThis.__eoka_choice = () => stop(null);
        this.addEventListener('change', begun, { capture: true, once: true });
    });
}
