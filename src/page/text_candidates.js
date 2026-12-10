function(text, mode) {
    // The one text matcher, behind text locators. Returns
    // matching interactive elements when there are any; otherwise the
    // innermost matching static elements, never their ancestors. `deepAll`
    // and `shadowOf` come from the enclosing resolve.js, which reaches open
    // shadow roots and the closed ones CDP hands it.
    // Runs of whitespace, line breaks and no-break spaces included, read as
    // one space: "Sign&nbsp;In" and "Sign<br>In" both match "Sign In".
    // Composed and decomposed accents compare equal, and soft hyphens and
    // zero-width spaces are not text.
    const squash = s => s.normalize('NFC').replace(/[\u00AD\u200B\u2060\uFEFF]/g, '').replace(/\s+/g, ' ').trim();
    const needle = mode === 'exact' ? squash(text) : squash(text).toLowerCase();
    const matches = el => {
        const raw = squash(el.innerText || el.textContent || el.value || '');
        return mode === 'exact' ? raw === needle : raw.toLowerCase().includes(needle);
    };
    const interactive = deepAll('a,button,input[type="submit"],input[type="button"],[role="button"],[onclick]').filter(matches);
    if (interactive.length) return interactive;
    return deepAll('label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th')
        .filter(matches)
        .filter(el => !Array.from(el.children).some(matches) && !Array.from(shadowOf(el)?.children || []).some(matches));
}
