// Whether `el` is the active element of its document. Focus is retargeted at
// each shadow host, so each root up the chain must name the node below it.
// Unlike host.shadowRoot, this sees closed roots.
const active = (el) => {
    for (let node = el, root = el.getRootNode(); ; node = root.host, root = node.getRootNode()) {
        if (root.activeElement !== node) return false;
        if (!(root instanceof ShadowRoot)) return true;
    }
};
// Whether `el` gets the keyboard, or null when only the pages around its frame
// know. A document names an active element, by default its <body>, even while
// another frame has the focus, so each document around it must name the frame.
const focused = (el) => {
    if (!el.isConnected || !active(el)) return false;
    const page = el.ownerDocument;
    const here = page.hasFocus();
    if (here && el === page.body && !el.matches(':focus')) return false;
    for (let view = page.defaultView; view !== view.top; view = view.parent) {
        // Not to be read from another origin. There, `hasFocus` may be false
        // because the whole tab is in the background.
        if (!view.frameElement) return here || null;
        if (!active(view.frameElement)) return false;
    }
    return true;
};
