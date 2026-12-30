// The element whose box shows `el`: the image for an <area> of an image map,
// which has no box of its own (`el` if no image uses the map), else `el`.
const drawnBy = (el) => {
    if (el.localName !== 'area') return el;
    const name = el.closest('map')?.name;
    const images = name ? Array.from(el.getRootNode().querySelectorAll('img[usemap]'))
        .filter(({ useMap }) => useMap.slice(useMap.indexOf('#') + 1) === name) : [];
    return images.find(image => image.checkVisibility({ visibilityProperty: true })) || images[0] || el;
};
