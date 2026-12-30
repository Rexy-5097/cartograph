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

/// `name` with a number on every part: the first of several is asked for by
/// `create#1`.
pub(crate) fn with_every_number(name: &str) -> String {
    let parts: Vec<String> = name
        .split('.')
        .map(|part| match numbered(part) {
            (_, Some(_)) => part.to_owned(),
            (part, None) => format!("{part}#1"),
        })
        .collect();
    parts.join(".")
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
        assert_eq!(with_every_number("A.create#2"), "A#1.create#2");
    }
}
