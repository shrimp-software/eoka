// Scrolls `el` to the middle of the viewport and of every scroller around it.
function scrollToMiddle(el) {
    // Since when `spot` has looked for a place on it in vain.
    if (globalThis.__eoka_sought?.el.deref() !== el) globalThis.__eoka_sought = { el: new WeakRef(el), since: performance.now() };
    const shown = drawnBy(el);
    shown.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    if (el.localName !== 'area' || shown === el) return;
    // The middle of a large image may be far from the area.
    for (let e = shown; e && getComputedStyle(e).position !== 'fixed';) {
        e = e.assignedSlot || e.parentElement || e.getRootNode().host;
        if (!e) return;
        const { x, y, width, height } = boxOf(el);
        const view = e === document.scrollingElement ? new DOMRect(0, 0, innerWidth, innerHeight) : e.getBoundingClientRect();
        e.scrollBy({ left: x + width / 2 - view.x - view.width / 2, top: y + height / 2 - view.y - view.height / 2, behavior: 'instant' });
    }
}
