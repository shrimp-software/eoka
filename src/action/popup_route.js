// How to pick the option with the key `key` (see `option_key.js`) in an open
// native drop-down.
//
// `steps`: how many arrow presses lead there from the current option
// (negative: up), and `fromHome` and `fromEnd` from the first and last one.
// `label` is what the control then shows. Null for a list, or if either option
// is out of the arrows' reach, or the tab is hidden.
//
// `route`, for a long way: the keys `anchor` (Home, End or null), then the text
// `typed`, which lands on the option labelled `landing`, then `arrows` steps,
// all from the option labelled `current`. Null if near, or if the page styles
// the drop-down itself.
function (key) {
  // Up to this many arrows, one by one.
  const FEW = 5;
  // How far from the target typing may land, and how much to type.
  const NEAR = 10;
  const LONGEST = 32;

  if (this.multiple || this.size > 1 || document.hidden) return null;
  const current = this.options[this.selectedIndex];
  const enabled = Array.from(this.options).filter(
    (option) => !option.disabled && !option.closest('optgroup[disabled]'));
  const rendered = (option) => {
    for (let node = option; node && node !== this; node = node.parentElement) {
      if (getComputedStyle(node).display === 'none') return false;
    }
    return true;
  };
  // Arrows skip an option that is not rendered; type-ahead does not.
  const stops = [];
  enabled.forEach((option, index) => {
    if (option === current || rendered(option)) stops.push(index);
  });
  const from = stops.indexOf(enabled.indexOf(current));
  const keys = optionKeys(this);
  const to = stops.indexOf(enabled.findIndex((option) => keys.get(option) === key));
  if (from < 0 || to < 0) return null;
  // An unrendered current option is no stop once left.
  const first = stops.findIndex((index) => rendered(enabled[index]));
  const last = stops.findLastIndex((index) => rendered(enabled[index]));
  const labels = enabled.map(
    (option) => (option.label || option.text).replace(/\s+/g, ' ').trim());
  const way = {
    steps: to - from,
    fromHome: to - first,
    fromEnd: to - last,
    label: labels[stops[to]],
    route: null,
  };
  if (Math.abs(way.steps) <= FEW || getComputedStyle(this).appearance === 'base-select') {
    return way;
  }

  const folded = labels.map((label) => label.toLowerCase());
  const uses = new Map();
  for (const label of labels) uses.set(label, (uses.get(label) || 0) + 1);

  const starts = [
    { anchor: null, at: from },
    { anchor: 'Home', at: first },
    { anchor: 'End', at: last },
  ];
  let best = null;
  const consider = (anchor, typed, at, landing) => {
    const arrows = to - at;
    const keys = (anchor ? 1 : 0) + typed.length + Math.abs(arrows);
    if (!best || keys < best.keys) best = { keys, anchor, typed, landing, arrows };
  };
  for (const { anchor, at } of starts) consider(anchor, '', at, null);

  // Type `text` as Chrome's type-ahead reads it: each key searches on from the
  // current option for everything typed so far, but a first letter pressed
  // again steps through the options that start with it.
  const type = (anchor, start, text) => {
    let at = start;
    let repeated = '';
    for (let typed = 1; typed <= Math.min(text.length, LONGEST); typed++) {
      const key = text[typed - 1];
      // Letters whose case folding or key input is not one to one.
      if (/[\ud800-\udfff]/.test(key) || key.toUpperCase().length !== 1) return;
      const cycles = typed === 1 || key === repeated;
      const prefix = cycles ? key : text.slice(0, typed);
      repeated = cycles ? key : '';
      for (let i = cycles ? 1 : 0; i <= enabled.length; i++) {
        const index = (at + i) % enabled.length;
        if (folded[index].startsWith(prefix)) {
          at = index;
          break;
        }
      }
      const stop = stops.indexOf(at);
      if (stop >= 0 && uses.get(labels[at]) === 1 && Math.abs(to - stop) <= NEAR) {
        consider(anchor, text.slice(0, typed), stop, labels[at]);
      }
    }
  };
  for (let near = Math.max(0, to - NEAR); near <= Math.min(last, to + NEAR); near++) {
    for (const { anchor, at } of starts) type(anchor, stops[at], folded[stops[near]]);
  }
  way.route = { ...best, current: labels[stops[from]] };
  return way;
}
