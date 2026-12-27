//! Message localization hook. Strings in code are written in English and double as lookup keys;
//! the trimmed sidecar ships English-only diagnostics (the old UI translation table was removed).
//!
//! `t!("Save")` returns the literal, `t!("{n} kills", n)` or `t!("{n} kills", n = list.len())`
//! fills `{name}` placeholders.

/// Translate a literal. English-only in the trimmed recording crate; kept as the hook for a future
/// sidecar locale table.
pub fn tr(en: &'static str) -> &'static str {
    en
}

/// Replaces `{name}` in a template. Unknown names are left as is.
pub fn fill(tpl: &str, args: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut rest = tpl;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let hit = after.find('}').and_then(|close| {
            let name = &after[..close];
            args.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (v, close))
        });
        match hit {
            Some((v, close)) => {
                out.push_str(v);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s)
    };
    ($s:literal, $($k:ident $(= $v:expr)?),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($s), &[$((stringify!($k), $crate::__t_arg!($k $(, $v)?))),+])
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __t_arg {
    ($k:ident) => {
        $k.to_string()
    };
    ($k:ident, $v:expr) => {
        $v.to_string()
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_named_slots() {
        let s = fill(
            "{a} of {b}, {missing} {",
            &[("a", "1".into()), ("b", "2".into())],
        );
        assert_eq!(s, "1 of 2, {missing} {");
    }
}
