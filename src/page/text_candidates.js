function(text, mode) {
    // The one text matcher, behind text locators. `deepAll` and `shadowOf`
    // come from the enclosing resolve.js, which reaches open shadow roots and
    // the closed ones CDP hands it.
    //
    // A match is the innermost rendered element whose text matches: never an
    // ancestor that merely contains it (`<div onclick><button>Buy now</button>`
    // is the button; `<body onclick><p>Welcome</p>` is the paragraph), and
    // never an element that is not rendered (a hidden mobile menu's "Login"
    // does not make the visible one ambiguous). A match whose nearest control
    // (link, button, [onclick], ...) shows exactly the same text is that
    // control: `<button><span>Save</span></button>` is the button. When any
    // match is a control, only controls are returned.
    //
    // Runs of whitespace, line breaks and no-break spaces included, read as
    // one space: "Sign&nbsp;In" and "Sign<br>In" both match "Sign In".
    // Composed and decomposed accents compare equal, and soft hyphens and
    // zero-width spaces are not text.
    const squash = s => s.normalize('NFC').replace(/[\u00AD\u200B\u2060\uFEFF]/g, '').replace(/\s+/g, ' ').trim();
    const needle = mode === 'exact' ? squash(text) : squash(text).toLowerCase();
    const textOf = el => squash(el.innerText || el.textContent || el.value || '');
    const matches = el => {
        const raw = textOf(el);
        return mode === 'exact' ? raw === needle : raw.toLowerCase().includes(needle);
    };
    const CONTROL = 'a,button,input[type="submit"],input[type="button"],[role="button"],[onclick]';
    const isControl = el => el.matches(CONTROL) && el.localName !== 'body' && el.localName !== 'html';
    const STATIC = 'label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th,dt,dd,legend,summary,caption,figcaption,b,strong,em,i,small,mark,code';
    const rendered = el => el.checkVisibility({ visibilityProperty: true });
    const parentOf = el => el.parentElement || el.getRootNode().host || null;
    const found = deepAll(CONTROL + ',' + STATIC).filter(el => isControl(el) || el.matches(STATIC))
        .filter(el => matches(el) && rendered(el));
    // Drop every match that holds another match, crossing shadow roots.
    const holders = new Set();
    for (const el of found) {
        for (let up = parentOf(el); up && !holders.has(up); up = parentOf(up)) holders.add(up);
    }
    const targets = [];
    for (const el of found) {
        if (holders.has(el)) continue;
        let target = el;
        if (!isControl(el)) {
            const own = textOf(el);
            for (let up = parentOf(el); up; up = parentOf(up)) {
                if (up.localName === 'body' || up.localName === 'html') break;
                if (isControl(up)) {
                    if (textOf(up) === own) target = up;
                    break;
                }
            }
        }
        if (!targets.includes(target)) targets.push(target);
    }
    const controls = targets.filter(isControl);
    return controls.length ? controls : targets;
}
