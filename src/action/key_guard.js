function(usable, lifetime) {
    // Watches keys sent without waiting (see key_guard.rs) from the target's
    // window, ahead of the page. Returns null where a key could land outside
    // its reach: a hidden page, whose timers are throttled, or a page with a
    // frame, which could take focus.
    const target = this, doc = this.ownerDocument, view = doc.defaultView;
    if(doc.hidden || view !== view.top || view.length > 0) return null;
    const down = new Set();
    let typed = 0, seen = 0, stopped = false, settled = true, expires = 0, handOver = null;
    const takes = () => view.length === 0 && usable.call(target);
    const onKey = event => {
        if(!event.isTrusted) return;
        // Later keys are someone else's, such as a person's after the
        // connection was lost. A key held back by a dialog keeps its time.
        if(event.timeStamp > expires) return guard.dispose();
        if(event.type === 'keydown') seen += 1;
        if(event.type === 'keyup') {
            if(down.delete(event.code)) {
                // Lets the page act on this character before the next: Chrome
                // runs no timer after a key until it has drawn a frame. The
                // second one runs after those a keyup listener sets.
                if(down.size === 0) {
                    settled = false;
                    view.setTimeout(() => view.setTimeout(() => { settled = true; }));
                }
                return;
            }
        } else if(down.size > 0) {
            // The character's own key, after its Shift.
            down.add(event.code);
            return;
        } else if(!stopped && settled && takes()) {
            typed += 1;
            down.add(event.code);
            return;
        } else {
            stopped = true;
        }
        event.preventDefault();
        event.stopImmediatePropagation();
    };
    // A frame that has loaded takes focus: the keys on their way would go to
    // its document, so this one keeps them until dispose() hands focus over.
    const onBlur = event => {
        if(event.target !== view || view.length === 0) return;
        stopped = true;
        // Chrome ignores a change of focus during another.
        view.queueMicrotask(() => {
            const frame = doc.activeElement;
            view.focus();
            const left = doc.activeElement;
            handOver = () => { if(doc.activeElement === left) frame.contentWindow?.focus(); };
        });
    };
    const listen = change => {
        for(const type of ['keydown', 'keyup']) view[change](type, onKey, true);
        view[change]('blur', onBlur, true);
    };
    const guard = {
        start() {
            expires = view.performance.now() + lifetime;
            stopped = false;
            settled = true;
            listen('addEventListener');
        },
        // Whether a key has been dropped, or the next one would be.
        poll() {
            expires = view.performance.now() + lifetime;
            stopped ||= !takes();
            return stopped;
        },
        // How many characters reached the target, and how many keydowns came
        // here at all.
        finish() {
            const counts = [typed, seen];
            guard.dispose();
            return counts;
        },
        dispose() {
            typed = seen = 0;
            down.clear();
            listen('removeEventListener');
            handOver?.();
            handOver = null;
        },
    };
    return guard;
}
