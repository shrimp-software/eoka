function(shown, wanted, exact) {
    // Whether the element shows `wanted`, exactly or among other text, in the
    // page's own spelling: "Sign in", which CSS shows as "SIGN IN". Not asked
    // when it is there as `shown`.
    const squash = s => s.replace(unseen, '').normalize('NFC').replace(/\s+/g, ' ').trim();
    const letters = s => squash(s).toLowerCase().replace(/\s/g, '');
    const text = squash(wanted);
    const holds = s => exact ? s === text : s.includes(text);
    if (holds(squash(shown))) return false;
    const blockOf = node => {
        let el = node.parentElement;
        while (el.parentElement && /^(inline$|contents)/.test(getComputedStyle(el).display)) el = el.parentElement;
        return el;
    };
    const joined = run => squash(run.map((node, i) =>
        i && blockOf(node) !== blockOf(run[i - 1]) ? ` ${node.data}` : node.data).join(''));
    const runs = spelledIn(this, letters(wanted), letters).filter(run => holds(joined(run)));
    if (!exact || runs.length !== 1) return !exact && runs.length > 0;
    const walker = document.createTreeWalker(this, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
        const node = walker.currentNode;
        if (!runs[0].includes(node) && squash(node.data)
            && node.parentElement.checkVisibility({ visibilityProperty: true })) return false;
    }
    return true;
}
