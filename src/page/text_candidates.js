function(text, mode) {
    // The one text matcher, behind find_by_text and text locators. Returns
    // matching interactive elements when there are any; otherwise the
    // innermost matching static elements, never their ancestors. `deepAll`
    // comes from the enclosing resolve.js and reaches open shadow roots.
    const needle = mode === 'exact' ? text : text.toLowerCase();
    const matches = el => {
        const raw = (el.innerText || el.textContent || el.value || '').trim();
        return mode === 'exact' ? raw === needle : raw.toLowerCase().includes(needle);
    };
    const interactive = deepAll('a,button,input[type="submit"],input[type="button"],[role="button"],[onclick]').filter(matches);
    if (interactive.length) return interactive;
    return deepAll('label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th')
        .filter(matches)
        .filter(el => !Array.from(el.children).some(matches) && !Array.from(el.shadowRoot?.children || []).some(matches));
}
