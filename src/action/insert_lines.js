function(on) {
    // Armed in the isolated world right before `Input.insertText`. Chrome
    // inserts that text line by line, each slower than the last. The trusted
    // `beforeinput` and `textInput` that carry the whole text still reach the
    // page first; if it lets them through, insert the text as one edit
    // instead. Whenever this does nothing, Chrome's own insertion runs.
    const view = this.ownerDocument.defaultView;
    view.removeEventListener('textInput', globalThis.eokaInsertLines);
    if (!on || !(this instanceof HTMLTextAreaElement)) return;
    globalThis.eokaInsertLines = event => {
        if (event.defaultPrevented || !event.data.includes('\n') || !this.matches(':focus')) return;
        const html = event.data.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
        if (this.ownerDocument.execCommand('insertHTML', false, html)) event.preventDefault();
    };
    view.addEventListener('textInput', globalThis.eokaInsertLines, {once: true});
}
