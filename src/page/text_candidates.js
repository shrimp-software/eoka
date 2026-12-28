function(text, mode) {
    // The one text matcher, behind text locators. `deepAll`, `slotted` and
    // `drawn` come from the enclosing resolve.js, which reaches open shadow
    // roots and the closed ones CDP hands it.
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
    // zero-width spaces are not text. Most text is printable ASCII with single
    // spaces already, which stays as it is.
    const squash = s => /^[!-~]+(?: [!-~]+)*$/.test(s) ? s
        : s.normalize('NFC').replace(/[\u00AD\u200B\u2060\uFEFF]/g, '').replace(/\s+/g, ' ').trim();
    const needle = mode === 'exact' ? squash(text) : squash(text).toLowerCase();
    const read = (el, inner = el.innerText) => squash(String(inner || el.textContent || el.value || ''));
    const texts = new Map();
    const textOf = el => {
        if (!texts.has(el)) texts.set(el, read(el));
        return texts.get(el);
    };
    const CONTROL = 'a,button,input[type="submit"],input[type="button"],[role="button"]:not(body,html),[onclick]:not(body,html)';
    const isControl = el => el.matches(CONTROL);
    const STATIC = 'label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th,dt,dd,legend,summary,caption,figcaption,b,strong,em,i,small,mark,code';
    const rendered = el => el.checkVisibility({ visibilityProperty: true });
    const parentOf = el => el.parentElement || el.getRootNode().host || null;
    // Reading `innerText` costs the element's whole subtree, so reading every
    // wrapper would read the page once per nesting level. An element's rendered
    // text is part of that of every ancestor in its document or shadow root,
    // which rules most wrappers out unread. Only spacing can differ between the
    // two, and at the element's edges a mark that composes with the letter
    // before it, or the final sigma. `key` drops all of those; `mayHold` needs
    // it only for text that has the last two.
    const key = s => squash(s).normalize('NFD').replace(/[\s\p{M}]/gu, '').toLowerCase().toUpperCase();
    const needleKey = key(needle);
    // The start is enough to look for, and a long pattern overflows RegExp.
    const start = Array.from(needle.toLowerCase().replace(/\s/g, '')).slice(0, 100);
    const spaced = new RegExp(start.map(c => c.replace(/[\\^$.*+?()[\]{}|]/, '\\$&')).join('[\\s\\u00AD\\u200B\\u2060\\uFEFF]*'));
    const mayHold = s => /[\p{M}\u03A3\u1160-\u11FF]/u.test(s)
        ? key(s).includes(needleKey)
        : spaced.test(s.normalize('NFC').toLowerCase());
    const candidates = deepAll(CONTROL + ',' + STATIC);
    // The text of a web component is its host's, shown by a <slot> in the
    // control or label of its shadow root, whose own `innerText` lacks it.
    // Not where a host is a candidate itself: that one has the text.
    const slots = new Map();
    for (const el of candidates) {
        if (!(isControl(el) || el.localName === 'label') || !slotted(el)) continue;
        let host = el.getRootNode().host;
        while (host && !host.matches(CONTROL + ',' + STATIC)) host = host.getRootNode().host;
        if (host) continue;
        slots.set(el, Array.from(el.querySelectorAll('slot')).flatMap(slot => slot.assignedNodes({ flatten: true })));
        texts.set(el, squash(drawn(el)));
    }
    // For each candidate, the outermost one around it since the last change of
    // subtree or shadow root.
    let top = null;
    const tops = candidates.map(el => top = top?.contains(el) ? top : el);
    // Whether text inside such an outermost candidate can match: rendered text
    // (`shown`), or else any text (`held`), since an element that renders none
    // is matched by its `textContent`.
    const probed = new Map();
    const probe = top => {
        if (!probed.has(top)) {
            const shown = !(top instanceof HTMLElement) || mayHold(top.innerText);
            probed.set(top, { shown, held: !shown && mayHold(top.textContent) });
        }
        return probed.get(top);
    };
    // Innermost first. `holders` hold a match, crossing shadow roots, and are
    // dropped; `excluded` render text that rules them out.
    const holders = new Set();
    const excluded = new Set();
    const found = [];
    for (let i = candidates.length - 1; i >= 0; i--) {
        const el = candidates[i];
        if (slots.has(el)) {
            const raw = textOf(el);
            if ((mode === 'exact' ? raw === needle : raw.toLowerCase().includes(needle)) && !holders.has(el)
                && rendered(el) && !slots.get(el).some(node => holders.has(node) || found.includes(node))) {
                found.push(el);
                for (let up = parentOf(el); up && !holders.has(up); up = parentOf(up)) holders.add(up);
            }
            continue;
        }
        // One that holds no other candidate is only read, below.
        const around = tops[i] !== el || probed.has(el) ? probe(tops[i]) : null;
        const shown = !around || around.shown;
        if (!shown && !around.held && !el.value) continue;
        if (holders.has(el) || (excluded.has(el) && el instanceof HTMLElement)) continue;
        if (!shown && !el.value && !mayHold(el.textContent)) continue;
        const inner = el.innerText;
        const raw = read(el, inner);
        if (mode === 'exact' ? raw === needle : raw.toLowerCase().includes(needle)) {
            if (!rendered(el)) continue;
            found.push(el);
            texts.set(el, raw);
            for (let up = parentOf(el); up && !holders.has(up); up = parentOf(up)) holders.add(up);
        } else if (inner && (!shown || mode === 'exact') && el.parentElement
            && !excluded.has(el.parentElement) && rendered(el)) {
            const own = key(inner);
            if (!own || (shown && needleKey.includes(own))) continue;
            // A text missing only from `tops[i]` says nothing of what is around it.
            const end = shown ? null : tops[i].parentElement;
            for (let up = el.parentElement; up !== end && !excluded.has(up); up = up.parentElement) excluded.add(up);
        }
    }
    found.reverse();
    const targets = new Set();
    for (const el of found) {
        let target = el;
        if (!isControl(el)) {
            const own = textOf(el);
            for (let up = parentOf(el); up; up = parentOf(up)) {
                if (isControl(up)) {
                    if (textOf(up) === own) target = up;
                    break;
                }
            }
        }
        targets.add(target);
    }
    const controls = Array.from(targets).filter(isControl);
    return controls.length ? controls : Array.from(targets);
}
