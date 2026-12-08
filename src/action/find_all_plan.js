// `this` is the array of matches. Returns, for a batched backend-id lookup,
// either the matches' lowest common ancestor (`wantRoot`) or each match's
// path from it: a step is an element-child index, or -1 for the host's author
// shadow root. Null when a per-element lookup is cheaper or safer: few
// matches, paths deeper than `maxDepth`, or an ancestor subtree far larger
// than the matches.
function (wantRoot, minimum, maxDepth, ratio) {
  const items = this;
  if (!Array.isArray(items) || items.length < minimum) return null;
  const indexes = new Map();
  const indexOf = (parent, child) => {
    let map = indexes.get(parent);
    if (!map) {
      map = new Map();
      const children = parent.children;
      for (let i = 0; i < children.length; i++) map.set(children[i], i);
      indexes.set(parent, map);
    }
    return map.get(child);
  };
  // Each chain lists [node, step into the next] from the document down.
  const chains = [];
  for (const item of items) {
    if (!(item instanceof Element)) return null;
    const chain = [];
    let node = item;
    for (;;) {
      const parent = node.parentNode;
      if (!parent) break;
      const index = indexOf(parent, node);
      if (index === undefined) return null;
      chain.push([parent, index]);
      if (parent instanceof ShadowRoot) {
        chain.push([parent.host, -1]);
        node = parent.host;
      } else {
        node = parent;
      }
      if (chain.length > 4096) return null;
    }
    if (!(node instanceof Document)) return null;
    chain.reverse();
    chains.push(chain);
  }
  // The common prefix of containers: its last container is the root.
  let common = chains[0].length;
  for (const chain of chains) {
    let i = 0;
    while (i < common && i < chain.length && chain[i][0] === chains[0][i][0]) i++;
    common = i;
  }
  if (common === 0) return null;
  const root = chains[0][common - 1][0];
  // An item that is the root itself (or an ancestor of it) has no path.
  const paths = [];
  let depth = 0;
  for (let n = 0; n < chains.length; n++) {
    const chain = chains[n];
    if (chain.length < common || chain[common - 1][0] !== root) return null;
    const path = chain.slice(common - 1).map(([, step]) => step);
    depth = Math.max(depth, path.length);
    paths.push(path);
  }
  if (depth > maxDepth) return null;
  // Elements within `depth` levels of the root, open shadow trees included.
  const budget = ratio * items.length + 1000;
  let level = [root];
  let seen = 0;
  for (let d = 0; d < depth && level.length; d++) {
    const next = [];
    for (const node of level) {
      for (const child of node.children) next.push(child);
      if (node.shadowRoot) next.push(node.shadowRoot);
    }
    seen += next.length;
    if (seen > budget) return null;
    level = next;
  }
  if (wantRoot) return root;
  return { paths, names: items.map((item) => item.localName), depth };
}
