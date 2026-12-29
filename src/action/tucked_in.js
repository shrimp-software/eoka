function tuckedIn(input) {
    // The thumb of a drawn slider whose <input type=range> only assistive
    // technology is to meet (React Aria: a clipped box of 1px inside the thumb),
    // or null for any other. A thumb with two inputs moves both ways, and its
    // arrow keys are not for one of them alone.
    let clipped = false;
    for (let el = input.parentElement, depth = 0; el && depth < 4; el = el.parentElement, depth++) {
        const { width, height } = el.getBoundingClientRect();
        const { overflow, position } = getComputedStyle(el);
        if (width > 1 || height > 1) {
            return clipped && width >= 4 && height >= 4 && position === 'absolute'
                && el.querySelectorAll(otherControl).length === 1 ? el : null;
        }
        clipped ||= overflow !== 'visible';
    }
    return null;
}
