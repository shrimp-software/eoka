// What takes a press for itself inside another element.
const otherControl = 'a,button,input,select,textarea,summary,iframe,audio,video,[contenteditable],[role="button"],[role="link"]';
// The element whose box shows `el`: the image for an <area> of an image map,
// which has no box of its own (`el` if no image uses the map); the first piece
// that shows of a link with `display: contents`, or of one that only holds
// floats or a layer over its card; else `el`. A block without a size may hide
// what it holds, so that is its own box.
const drawnBy = (el) => {
    if (el.localName !== 'area') {
        const shows = (el) => {
            const { width, height } = el.getBoundingClientRect();
            return width > 0 && height > 0;
        };
        if (shows(el) || !/^(contents|inline)$/.test(getComputedStyle(el).display)) return el;
        return Array.from((el.shadowRoot || el).querySelectorAll('*')).slice(0, 64).find(piece => shows(piece)
            && piece.checkVisibility({ visibilityProperty: true }) && (el.shadowRoot || piece.closest(otherControl)?.contains(el) !== false)) || el;
    }
    const name = el.closest('map')?.name;
    const images = name ? Array.from(el.getRootNode().querySelectorAll('img[usemap]'))
        .filter(({ useMap }) => useMap.slice(useMap.indexOf('#') + 1) === name) : [];
    return images.find(image => image.checkVisibility({ visibilityProperty: true })) || images[0] || el;
};
