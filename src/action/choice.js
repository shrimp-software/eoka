const choice = (select, picked) => {
    // Whether keys chose the wanted option, what the select holds now, and
    // whether that is no choice at all: nothing, or a first option that only
    // says what the list is for. Where none of these signs is there, as for a
    // quantity of 1, the option counts as a real one.
    const first = select.options[0];
    const label = (first?.label || '').trim();
    const signs = /^\p{P}|(\.{3}|…|:)$|^((bulk|more|other)\s+)?actions$|^more$|^(choose|go to|jump to|please|select)(\s|$)/iu;
    const titled = !!first && (!first.value.trim() || first.disabled || first.hidden || (!/\d/.test(label) && signs.test(label)));
    const prompt = !select.multiple && (select.selectedIndex < 0 || (select.selectedIndex === 0 && titled));
    return { picked, selected: Array.from(select.selectedOptions, o => o.value), prompt };
};
