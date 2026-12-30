// Where `root` holds the letters `wanted`, at least partly in text that CSS shows
// in others: runs of drawn text nodes. Capitals (`text-transform: uppercase`) turn
// "ß" into "SS" and the "i" of a Turkish page into "İ", and drop Greek accents.
// `letters` takes from a text what counts of it.
const spelledIn = (root, wanted, letters) => {
    // Costs next to nothing, and is mostly all.
    if (!wanted || !letters((root.documentElement || root).textContent ?? '').includes(wanted)) return [];
    const nodes = [];
    const starts = [];
    let text = '';
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
        nodes.push(walker.currentNode);
        starts.push(text.length);
        text += letters(walker.currentNode.data);
    }
    const drawn = node => node.parentElement?.checkVisibility({ visibilityProperty: true });
    const runs = [];
    let first = 0;
    for (let at = text.indexOf(wanted); at >= 0;) {
        while (starts[first + 1] <= at) first++;
        let last = first;
        while (starts[last + 1] < at + wanted.length) last++;
        const run = nodes.slice(first, last + 1);
        if (run.every(node => drawn(node) || !letters(node.data))
            && run.some(node => node.parentElement && getComputedStyle(node.parentElement).textTransform !== 'none')) runs.push(run);
        // Once is enough in one text node.
        at = text.indexOf(wanted, first < last ? at + 1 : Math.max(at + 1, (starts[last + 1] ?? text.length) - wanted.length + 1));
    }
    return runs;
};
