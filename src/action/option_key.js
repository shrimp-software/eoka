// Names each option of a drop-down by its value, or by that and a number if
// options before it have the same one: a list of countries by dialling code has
// several with "+1". The disabled ones are counted last.
const optionKeys = (select) => {
    const keys = new Map(), seen = new Map();
    const options = Array.from(select.options || []);
    const off = new Set(options.filter(option => option.disabled || option.closest('optgroup[disabled]')));
    for (const option of [...options.filter(option => !off.has(option)), ...off]) {
        const before = seen.get(option.value) || 0;
        seen.set(option.value, before + 1);
        keys.set(option, before ? `${option.value}\0${before}` : option.value);
    }
    return keys;
};
const chosenKeys = (select, keys = optionKeys(select)) => Array.from(select.selectedOptions || [], option => keys.get(option));
