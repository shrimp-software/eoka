((el, step) => {
    // Puts the caret behind the text of a field that is about to be typed
    // into, unless the page has put it, or a selection, somewhere itself.
    // `select.modify` tells the page no more than that the selection changed.
    //
    // 'kept': for a field that has the focus. 'focus': focuses the field and does so. 'arm': before the click that
    // focuses it, notes the text and where the click puts the caret. 'choose':
    // after that click. 'check': after the key it asked for. Answers with the
    // key to press: 'line' or 'document' for the end of either, else null; or
    // 'ignored' if the frame did not take the focus.
    const editor = el.isContentEditable;
    const text = editor ? el.textContent : el.value;
    const select = el.ownerDocument.getSelection();
    // An email or number field tells no positions: null.
    const caret = () => editor || el.selectionStart === el.selectionEnd ? el.selectionStart ?? null : 'range';
    // A mask shows blanks that are yet to be filled, "(555) 1__-____", and
    // takes the next digit in the first one.
    const blanks = /[^\p{L}\p{N}]*_[^\p{L}\p{N}]*$/u;
    const end = /\p{L}/u.test(text) ? text.length : text.replace(blanks, '').length;
    const toEnd = () => {
        if (end < text.length && caret() !== null) el.setSelectionRange(end, end);
        else select.modify('move', 'forward', 'documentboundary');
        return null;
    };
    const role = el.getAttribute('role');
    // An editor has a caret of its own, which follows the keyboard. A part of
    // a date is `contenteditable` too, but End sets it to its highest value.
    const editorKey = () => text && role !== 'spinbutton' ? 'document' : null;
    // The caret of an `<input autofocus>` stands before its text until somebody
    // touches the page. In a larger field that may be the place for a reply.
    const untouched = () => el instanceof HTMLInputElement && text && !navigator.userActivation.hasBeenActive
        && (caret() === 0 || (caret() === null && !select.toString()));

    if (step === 'kept') return untouched() ? toEnd() : null;

    if (step === 'focus') {
        // The <body> of a frame is its active element without any focus.
        const had = focused(el) ?? el !== el.ownerDocument.body;
        const before = caret();
        el.focus();
        if (had && active(el)) return untouched() ? toEnd() : null;
        // A sandboxed frame takes no focus from a script without a gesture. A
        // window behind another has none either, but its fields take text.
        if (!el.ownerDocument.hasFocus() && !active(el)) return 'ignored';
        if (editor) return editorKey();
        if (!active(el) || !text || el.value !== text || caret() !== before) return null;
        // `select()` leaves no trace but this in a field without positions.
        return before === null && select.toString() ? null : toEnd();
    }
    if (step === 'arm') {
        const noted = globalThis.eokaAppend = {text};
        if (editor) return null;
        el.ownerDocument.defaultView.addEventListener('mousedown', event => {
            const shadowRoots = [];
            for (let root = el.getRootNode(); root instanceof ShadowRoot; root = root.host.getRootNode()) shadowRoots.push(root);
            const at = el.ownerDocument.caretPositionFromPoint?.(event.clientX, event.clientY, {shadowRoots});
            if (at?.offsetNode === el) noted.clicked = at.offset;
        }, {capture: true, once: true});
        return null;
    }
    const noted = globalThis.eokaAppend;
    if (step === 'choose') {
        if (editor) return editorKey();
        const at = noted.at = caret();
        if (!text || text !== noted.text || at === 'range' || at === end) return null;
        if (at === null ? select.toString() : Math.abs(at - (noted.clicked ?? at)) > 1) return null;
        // End is for the list or the number there, or leads past the blanks.
        if (role === 'combobox' || role === 'spinbutton' || end < text.length) return toEnd();
        return el instanceof HTMLTextAreaElement ? 'document' : 'line';
    }
    // The page kept the key from the field, or it led to the other end, as in
    // right-to-left text on macOS. A mask may have led it to its first blank.
    const at = caret();
    if (editor || text !== noted.text || at === 'range') return null;
    const kept = at === null || at === noted.at || at === 0;
    return kept && !(at !== null && blanks.exec(text)?.index <= at) ? toEnd() : null;
})
