function(wanted, shown) {
    // Whether an <input> shows `wanted` in another encoding of the same text:
    // with its accents composed, or as Chrome itself keeps an email address.
    // Or whether the page completed it, as a combo box does.
    if (wanted.normalize('NFC') === shown.normalize('NFC')) return true;
    // Half-width katakana as full-width, and the other way round.
    const wide = s => s.replace(/[\u3000\uFF01-\uFFEF]+/g, run => run.normalize('NFKC')).normalize('NFC');
    if (wide(wanted) === wide(shown)) return true;
    // "Nor" may show as "Norway" while the rest is still selected, for the next
    // key to replace. Words only: 100 is not 10, USD not US, and one letter
    // says too little.
    const words = /^\p{L}\p{M}*[\p{L}\p{M}][\p{L}\p{M} .,'’()&-]*$/u;
    const capitals = shown === shown.toUpperCase() && shown !== shown.toLowerCase();
    if (/^(text|search)$/.test(this.type) && words.test(wanted) && words.test(shown) && !capitals
        && this.selectionStart === wanted.length && this.selectionEnd === shown.length
        && shown.slice(0, wanted.length).toLowerCase() === wanted.toLowerCase()) return true;
    if (this.type !== 'email') return false;
    // Chrome takes white space off both ends.
    const text = wanted.replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, '');
    if (text === shown) return true;
    // It keeps the domain in ASCII: "xn--pklad-zsa96e.cz".
    const [local, domain, ...rest] = text.split('@');
    const [shownLocal, ascii] = shown.split('@');
    if (!domain || rest.length || local !== shownLocal || !ascii?.includes('xn--') || /\s/.test(domain)) return false;
    try {
        return new URL(`http://${domain}`).href === `http://${ascii}/`;
    } catch {
        return false;
    }
}
