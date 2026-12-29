function(wanted, shown) {
    // Whether an <input> shows `wanted` in another encoding of the same text:
    // with its accents composed, or as Chrome itself keeps an email address.
    if (wanted.normalize('NFC') === shown.normalize('NFC')) return true;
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
