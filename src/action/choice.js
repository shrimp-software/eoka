const choice = (select, picked) => {
    // Whether keys chose the wanted option, what the select holds now, and
    // what that says. `prompt`: no choice at all, nothing or a first option that
    // only says what the list is for. `first`: a first option without such a
    // sign, which the title of a menu in any language may be. Not where it is a
    // number like others in the list, such as a quantity of 1, and neither where
    // the page marks the list as wrong.
    const [first, ...others] = select.options;
    const label = (first?.label || '').trim();
    const signs = /^\p{P}|(\.{3}|…|:)$|^((bulk|more|other)\s+)?actions$|^more$|^(choose|go to|jump to|please|select)(\s|$)/iu;
    const number = /\d/.test(label);
    const titled = !!first && (!first.value.trim() || first.disabled || first.hidden || (!number && signs.test(label)));
    const wrong = select.validity.customError || select.getAttribute('aria-invalid') === 'true';
    const back = !select.multiple && !wrong && select.selectedIndex <= 0;
    const prompt = back && (select.selectedIndex < 0 || titled);
    const counts = number && others.some(o => /\d/.test(o.label));
    return { picked, selected: Array.from(select.selectedOptions, o => o.value), prompt, first: back && !counts };
};
