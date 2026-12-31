//! eoka's functions, kept in its isolated worlds.
//!
//! The first call in a world carries the function's source and leaves the
//! function in the world. Once Chrome has answered it, later calls there name
//! the function instead, so a repeated look at a page sends a few hundred bytes.
//!
//! What differs from call to call is an argument, never part of the source:
//! a renderer compiles a source that it has had before, in any frame, only once.

use crate::util::LockExt;
use std::borrow::Cow;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, OnceLock,
};

use super::WORLD_MISMATCH;

/// A shorter function is sent whole every time: its name saves little.
const WORTH_KEEPING: usize = 256;

/// How many nodes a world remembers at most; the oldest go first.
const REMEMBERED: usize = 1000;

/// What one world keeps.
///
/// This is tied to one [`World`](super::World) and dropped with it, so a world
/// that replaces another starts empty and gets the sources again.
#[derive(Clone, Default)]
pub(in crate::action) struct Kept(Arc<Contents>);

#[derive(Default)]
struct Contents {
    /// The functions: a bit for each number [`find`] gives.
    functions: AtomicU64,
    /// Whether a call that holds the world's token there has answered.
    claimed: AtomicBool,
}

impl Kept {
    /// What a call into the world does before it checks the token, which it
    /// has as `token`: the first one leaves it there.
    pub(in crate::action) fn claim(&self) -> String {
        if self.claimed() {
            String::new()
        } else {
            format!("globalThis.{}??=token;", mark())
        }
    }

    /// Chrome answered a call that began with [`Self::claim`].
    pub(in crate::action) fn note_claim(&self) {
        self.0.claimed.store(true, Ordering::Relaxed);
    }

    pub(in crate::action) fn claimed(&self) -> bool {
        self.0.claimed.load(Ordering::Relaxed)
    }

    /// The declaration of `function` for a call on an object of the world.
    pub(in crate::action) fn method(&self, function: &'static str) -> Cow<'static, str> {
        if function.len() < WORTH_KEEPING {
            return function.into();
        }
        let function = self.expression(function);
        format!("function(...args){{return {function}.apply(this,args)}}").into()
    }

    /// The declaration of `function` for a call by context id, whose first
    /// argument is the world's token and the rest `function`'s. It throws
    /// [`WORLD_MISMATCH`], leaving nothing behind, in any other world.
    pub(in crate::action) fn checked(&self, function: &'static str) -> String {
        self.checked_then(function, "", "return found")
    }

    /// [`Self::checked`], which holds what `function` returns for the one call
    /// of [`Self::on_held`] with the same key, the argument after the token.
    pub(in crate::action) fn checked_and_held(&self, function: &'static str) -> String {
        let hold = format!("globalThis.{}_held=[key,found];return found", mark());
        self.checked_then(function, "key,", &hold)
    }

    /// [`Self::checked`], which remembers a node that `function` returns under
    /// a key, the argument after the token, for [`Self::on_remembered`], without
    /// keeping it alive.
    pub(in crate::action) fn checked_and_remembered(&self, function: &'static str) -> String {
        let remember = format!(
            "if(found?.nodeType){{const nodes=globalThis.{mark}_nodes??=new Map();\
             if(nodes.size>={REMEMBERED})nodes.delete(nodes.keys().next().value);\
             nodes.set(key,new WeakRef(found))}}return found",
            mark = mark()
        );
        self.checked_then(function, "key,", &remember)
    }

    /// The declaration of a call by context id that runs `function` on the node
    /// remembered under a key and returns its result in an array: null if this
    /// is not eoka's world, or no longer has the node in its document. The
    /// arguments are the world's token, the key and `function`'s.
    pub(in crate::action) fn on_remembered(&self, function: &'static str) -> String {
        format!(
            "function(token,key,...args){{\
             const node=globalThis.{mark}===token&&globalThis.{mark}_nodes?.get(key)?.deref();\
             return node&&node.ownerDocument===document?[{function}.apply(node,args)]:null}}",
            function = self.expression(function),
            mark = mark()
        )
    }

    /// `key` is "key," if an argument of that name comes after the token.
    fn checked_then(&self, function: &'static str, key: &str, then: &str) -> String {
        let function = self.expression(function);
        format!(
            "function(token,{key}...args){{{claim}\
             const run=globalThis.{mark}===token&&{function};\
             if(!run)throw new Error('{WORLD_MISMATCH}');\
             const found=run(...args);{then}}}",
            claim = self.claim(),
            mark = mark()
        )
    }

    /// The declaration of a call by context id that runs `function` on the node
    /// held under a key, and returns its result in an array: null if there is
    /// none, as when another lookup came between. The arguments are the world's
    /// token, the key and `function`'s.
    pub(in crate::action) fn on_held(&self, function: &'static str) -> String {
        format!(
            "function(token,key,...args){{\
             const [held,node]=globalThis.{mark}===token&&globalThis.{mark}_held||[];\
             if(held!==key)return null;\
             delete globalThis.{mark}_held;\
             return node?.nodeType?[{function}.apply(node,args)]:null}}",
            function = self.expression(function),
            mark = mark()
        )
    }

    /// Chrome answered a call of `function`, so the world has it.
    pub(in crate::action) fn note(&self, function: &'static str) {
        if function.len() >= WORTH_KEEPING {
            self.0
                .functions
                .fetch_or(bit(find(function).0), Ordering::Relaxed);
        }
    }

    /// `function` by name if the world has it, else its source, which leaves
    /// it there.
    pub(super) fn expression(&self, function: &'static str) -> String {
        if function.len() < WORTH_KEEPING {
            return format!("({function})");
        }
        let (number, source) = find(function);
        if bit(number) == 0 {
            return format!("({source})");
        }
        let name = format!("globalThis.{}_{number}", mark());
        if self.0.functions.load(Ordering::Relaxed) & bit(number) == 0 {
            format!("({name}??=({source}))")
        } else {
            name
        }
    }
}

/// 0 for a number too high to have a bit: that function is sent whole every time.
fn bit(number: usize) -> u64 {
    u32::try_from(number)
        .ok()
        .and_then(|number| 1_u64.checked_shl(number))
        .unwrap_or(0)
}

/// The name of this client's token in a world, and the start of its functions'
/// names there. Chrome gives every client of a page the same world for the same
/// world name, so another eoka, maybe of another version, keeps its own beside
/// these. An element's `id` is a global in every world too, and a page cannot
/// guess this one.
pub(in crate::action) fn mark() -> &'static str {
    static MARK: OnceLock<String> = OnceLock::new();
    MARK.get_or_init(|| format!("__eoka_{:x}", fastrand::u64(1 << 60..)))
}

/// The number of the function with this source, given on first use, and what is
/// sent of the source. Numbers hold for the whole process, so a name means the
/// same source in every world.
fn find(source: &'static str) -> (usize, Arc<str>) {
    static FUNCTIONS: Mutex<Vec<(&'static str, Arc<str>)>> = Mutex::new(Vec::new());
    let mut functions = FUNCTIONS.lock_unpoisoned();
    let known = functions.iter().enumerate();
    if let Some((number, (_, compact))) = known.into_iter().find(|(_, (known, _))| *known == source)
    {
        return (number, Arc::clone(compact));
    }
    let compact: Arc<str> = compact(source).into();
    functions.push((source, Arc::clone(&compact)));
    (functions.len() - 1, compact)
}

/// `source` without indentation and comment lines.
fn compact(source: &str) -> String {
    let mut compact = String::with_capacity(source.len());
    for line in source.lines().map(str::trim) {
        if !line.is_empty() && !line.starts_with("//") {
            compact.push_str(line);
            compact.push('\n');
        }
    }
    compact
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: &str = concat!(
        "function(a){\n    // Doubles `a`.\n    return a * 2; // twice\n\n}//",
        "................................................................................",
        "................................................................................",
        "................................................................................",
    );

    #[test]
    fn a_world_gets_the_source_until_it_has_answered() {
        let (kept, other) = (Kept::default(), Kept::default());
        let first = kept.method(LONG);
        assert!(first.contains("return a * 2; // twice") && !first.contains("Doubles"));
        assert_eq!(kept.method(LONG), first, "nothing answered yet");
        kept.note(LONG);
        let named = kept.method(LONG);
        assert!(named.len() < 100 && !named.contains("a * 2"), "{named}");
        assert!(kept.checked(LONG).contains("??=token;"));
        kept.note_claim();
        assert!(kept.checked(LONG).len() < 250);
        assert_eq!(other.method(LONG), first, "another world has nothing");
    }

    #[test]
    fn a_short_function_goes_as_it_is() {
        let kept = Kept::default();
        kept.note("function(){return 1}");
        assert_eq!(kept.method("function(){return 1}"), "function(){return 1}");
        assert!(kept.checked("() => 1").contains("(() => 1)"));
    }

    #[test]
    fn a_number_without_a_bit_is_never_kept() {
        assert_eq!((bit(0), bit(63), bit(64)), (1, 1 << 63, 0));
    }

    // `compact` works line by line, so no text may span lines.
    #[test]
    fn no_script_has_a_text_of_several_lines() {
        for folder in ["src/action", "src/page", "src/page/input", "src"] {
            let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
            for file in std::fs::read_dir(folder).unwrap() {
                let path = file.unwrap().path();
                if path.extension().is_none_or(|kind| kind != "js") {
                    continue;
                }
                let script = std::fs::read_to_string(&path).unwrap();
                for line in script.lines().filter(|line| !line.trim().starts_with("//")) {
                    let ticks = line.matches('`').count();
                    assert!(ticks % 2 == 0, "{}: {line}", path.display());
                    assert!(!line.ends_with('\\'), "{}: {line}", path.display());
                }
            }
        }
    }
}
