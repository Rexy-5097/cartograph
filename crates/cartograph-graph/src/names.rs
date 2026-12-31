//! Which declaration a written name means (#301, ADR-0025).
//!
//! A function, method or class is named by the declarations around it,
//! `AuditRepo.create`, and by a number when an earlier one in its file has the
//! same names, `create#2`. A person writes as much of that as it takes:
//! `create` where nothing else is called so, and more where something is.

use cartograph_core::{Node, NodeKind};

/// Whether `node` is one that `query`, a name without a qualifier, may mean:
/// the last part of a declaration's name, or all of it. Any other node is
/// asked for by its whole name: a file, a route and the table `public.orders`
/// have dots of their own.
#[must_use]
pub fn may_mean(query: &str, node: &Node) -> bool {
    if is_declaration(node.kind()) {
        may_mean_declaration(query, node.name())
    } else {
        node.name() == query
    }
}

/// [`may_mean`] for the full name of a declaration.
///
/// `create` means `create#2` as well, and `create#1` the first of them only,
/// which itself has no number.
#[must_use]
pub fn may_mean_declaration(query: &str, name: &str) -> bool {
    let mut parts = name.rsplit('.');
    query.rsplit('.').all(|asked| {
        let (asked, number) = numbered(asked);
        parts.next().map(numbered).is_some_and(|(part, has)| {
            part == asked && number.is_none_or(|number| number == has.unwrap_or("1"))
        })
    })
}

/// Whether `query` gives every part of `node`'s name, its numbers aside.
pub(crate) fn is_whole(query: &str, node: &Node) -> bool {
    let parts = |name: &str| name.split('.').count();
    may_mean(query, node) && parts(query) == parts(node.name())
}

/// The kinds that are named by what is around them.
pub(crate) const fn is_declaration(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function | NodeKind::Method | NodeKind::Class | NodeKind::Variable
    )
}

/// The last part of a declaration's name, without its number: what it is
/// called where it is written.
#[must_use]
pub fn own_name(name: &str) -> &str {
    numbered(name.rsplit('.').next().unwrap_or(name)).0
}

/// `name` with a `#1` where it has no number, which asks for the first of
/// several: on one part of it, the last before the others, and then on all.
pub(crate) fn with_first_numbers(name: &str) -> impl Iterator<Item = String> + '_ {
    let parts: Vec<&str> = name.split('.').collect();
    let bare = |at: &usize| numbered(parts[*at]).1.is_none();
    let bare: Vec<usize> = (0..parts.len()).filter(bare).collect();
    let one = bare.iter().rev().map(|at| vec![*at]);
    let mut chosen: Vec<Vec<usize>> = one.collect();
    if bare.len() > 1 {
        chosen.push(bare);
    }
    chosen.into_iter().map(move |chosen| {
        let part = |(at, part): (usize, &&str)| {
            let number = if chosen.contains(&at) { "#1" } else { "" };
            format!("{part}{number}")
        };
        let parts: Vec<String> = parts.iter().enumerate().map(part).collect();
        parts.join(".")
    })
}

/// [`own_name`] of the declaration directly around the one called `name`.
pub(crate) fn name_around(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(around, _)| own_name(around))
}

/// Whether an earlier declaration has `name`'s, or that of one around it.
pub(crate) fn has_a_number(name: &str) -> bool {
    name.split('.').any(|part| numbered(part).1.is_some())
}

/// Whether `query` asks for the first of several by its number, which no name
/// shows: `create#1`.
#[must_use]
pub fn asks_for_a_first(query: &str) -> bool {
    query.split('.').any(|part| numbered(part).1 == Some("1"))
}

/// A part of a name and its number. The private `#total` of a TypeScript class
/// has none: no name starts with a digit.
fn numbered(part: &str) -> (&str, Option<&str>) {
    match part.rsplit_once('#') {
        Some((name, number))
            if !name.is_empty()
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (name, Some(number))
        }
        _ => (part, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_the_end_of_a_name() {
        for (query, name, means) in [
            ("create", "create", true),
            ("create", "AuditRepo.create", true),
            ("AuditRepo.create", "AuditRepo.create", true),
            ("AuditRepo.create", "shop.AuditRepo.create", true),
            ("OrderRepo.create", "AuditRepo.create", false),
            ("Repo.create", "AuditRepo.create", false),
            ("AuditRepo", "AuditRepo.create", false),
            ("AuditRepo.create", "create", false),
            (".create", "AuditRepo.create", false),
            // Numbers.
            ("create", "create#2", true),
            ("create#2", "create#2", true),
            ("create#2", "create", false),
            ("create#1", "create", true),
            ("create#1", "create#2", false),
            ("A.create", "A#2.create", true),
            ("A#1.create", "A#2.create", false),
            // A private member is called `#total`, and has no number.
            ("#total", "Cart.#total", true),
            ("total", "Cart.#total", false),
        ] {
            assert_eq!(may_mean_declaration(query, name), means, "{query} {name}");
        }
    }

    #[test]
    fn what_a_declaration_is_called_where_it_is_written() {
        assert_eq!(own_name("AuditRepo.create"), "create");
        assert_eq!(own_name("create#2"), "create");
        assert_eq!(own_name("Cart.#total"), "#total");
    }

    #[test]
    fn the_first_of_several_is_asked_for_by_the_part_that_has_a_namesake() {
        let forms = |name| with_first_numbers(name).collect::<Vec<_>>();
        assert_eq!(forms("create"), ["create#1"]);
        assert_eq!(
            forms("A.create"),
            ["A.create#1", "A#1.create", "A#1.create#1"]
        );
        assert_eq!(forms("A.create#2"), ["A#1.create#2"]);
        assert!(forms("create#2").is_empty());
        assert!(asks_for_a_first("app/main.py:A#1.create"));
        assert!(!asks_for_a_first("app/main.py:A.create#2"));
    }
}
