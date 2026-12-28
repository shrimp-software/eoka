function() {
    // The text of a contenteditable editor with its line breaks, which
    // `textContent` drops: a block, a <br> or a preserved "\n" starts a line.
    // The <br> or "\n" that ends a block only holds its last line open.
    // Chrome writes some typed spaces as no-break ones; they read as spaces.
    // A zero-width character alone is how editors hold an empty line open.
    // A NUL stands for the lines CodeMirror leaves out while they are not in
    // view, for which it puts one empty block.
    const lines = [];
    let line = null;
    const end = () => { if (line !== null) lines.push(line); line = null; };
    const visit = (node) => {
        if (node.nodeType === Node.TEXT_NODE) {
            if (/^[\u200b\ufeff]+$/.test(node.data)) { line ??= ''; return; }
            const kept = /^(pre|break-spaces)/.test(getComputedStyle(node.parentElement).whiteSpace);
            // Between blocks, collapsed white space is only markup.
            if (!kept && line === null && /^[ \t\n\r]*$/.test(node.data)) return;
            const parts = kept ? node.data.split('\n') : [node.data.replace(/[\n\r]/g, ' ')];
            parts.forEach((part, i) => {
                if (i) { line ??= ''; end(); }
                if (part) line = (line ?? '') + part;
            });
        } else if (node.localName === 'br') {
            line ??= '';
            end();
        } else if (node.nodeType === Node.ELEMENT_NODE) {
            const display = getComputedStyle(node).display;
            if (display === 'none' || node.matches('[data-slate-placeholder],.cm-placeholder')) return;
            if (node.matches('.cm-gap')) { end(); lines.push('\0'); return; }
            const block = !/^(inline|contents|ruby)/.test(display);
            if (block) end();
            node.childNodes.forEach(visit);
            if (block) end();
        }
    };
    this.childNodes.forEach(visit);
    end();
    return lines.join('\n').replace(/\u00a0/g, ' ');
}
