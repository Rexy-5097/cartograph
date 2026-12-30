//! Whether a Django `re_path` pattern fits a path (issue #323).
//!
//! A tester and no more: such a pattern is still not turned into a route, and
//! what it captures is not known. It answers one question, whether a route
//! that could not be read takes a request before the one that would be linked.
//!
//! A pattern is followed over the whole set of positions it may have reached,
//! so no choice is ever taken back and a pattern such as `^(a+)+$` costs no more
//! than its length times that of the path. Lookarounds, back references, flags
//! and `\b` are not read, and [`Pattern::read`] says so with `None`.

use std::collections::BTreeSet;

/// How deep the groups of a pattern may nest.
const MAX_DEPTH: usize = 50;
/// The largest count in `{m,n}`.
const MAX_COUNT: usize = 64;
/// How many steps one test may take.
const MAX_STEPS: usize = 100_000;

/// A pattern that is read.
#[derive(Debug, Clone)]
pub(crate) struct Pattern(Node);

#[derive(Debug, Clone)]
enum Node {
    /// One character out of these, or, when `true`, out of all others.
    One(Vec<Item>, bool),
    Start,
    End,
    AnyOf(Vec<Node>),
    Each(Vec<Node>),
    Repeat {
        node: Box<Node>,
        least: usize,
        most: Option<usize>,
    },
}

/// Part of a set of characters.
#[derive(Debug, Clone, Copy)]
enum Item {
    Range(char, char),
    /// `\d`, `\w` or `\s`, and whether it is the capital one.
    Class(char, bool),
}

impl Item {
    fn holds(self, c: char) -> bool {
        match self {
            Self::Range(first, last) => first <= c && c <= last,
            Self::Class(class, negated) => {
                let is = match class {
                    'd' => c.is_numeric(),
                    's' => c.is_whitespace(),
                    _ => c.is_alphanumeric() || c == '_',
                };
                is != negated
            }
        }
    }
}

impl Pattern {
    /// Reads `pattern`; `None` when something in it is not understood.
    pub(crate) fn read(pattern: &str) -> Option<Self> {
        let mut reader = Reader {
            rest: pattern.chars().collect(),
            at: 0,
            depth: 0,
        };
        let node = reader.any_of()?;
        (reader.at == reader.rest.len()).then_some(Self(node))
    }

    /// Whether the pattern is found in `text`, as Python's `re.search` finds
    /// it. `None` when that takes too long to say.
    pub(crate) fn fits(&self, text: &str) -> Option<bool> {
        let text: Vec<char> = text.chars().collect();
        let mut steps = MAX_STEPS;
        let ends = ends(&self.0, &text, (0..=text.len()).collect(), &mut steps)?;
        Some(!ends.is_empty())
    }
}

/// The text every path that fits `pattern` starts with, as far as it is written
/// out: `api/orders/` for `^api/orders/(?:stats|summary)/$`. Empty without a
/// `^`, and for a pattern that may offer a choice of beginnings.
pub(crate) fn lead(pattern: &str) -> String {
    let chosen = pattern.contains('|')
        && !matches!(Pattern::read(pattern), Some(Pattern(Node::AnyOf(of))) if of.len() == 1);
    let Some(rest) = pattern.strip_prefix('^').filter(|_| !chosen) else {
        return String::new();
    };
    let mut lead = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped) if !escaped.is_alphanumeric() => lead.push(escaped),
                _ => break,
            },
            // What is repeated may be there no times at all.
            '*' | '+' | '?' | '{' => {
                lead.pop();
                break;
            }
            '.' | '^' | '$' | '[' | ']' | '(' | ')' | '|' | '}' => break,
            c => lead.push(c),
        }
    }
    lead
}

struct Reader {
    rest: Vec<char>,
    at: usize,
    depth: usize,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.rest.get(self.at).copied()
    }

    /// Passes over `text` when it comes next.
    fn take(&mut self, text: &str) -> bool {
        let found = text
            .chars()
            .enumerate()
            .all(|(i, c)| self.rest.get(self.at + i) == Some(&c));
        if found {
            self.at += text.chars().count();
        }
        found
    }

    fn any_of(&mut self) -> Option<Node> {
        let mut branches = vec![self.each()?];
        while self.take("|") {
            branches.push(self.each()?);
        }
        Some(Node::AnyOf(branches))
    }

    fn each(&mut self) -> Option<Node> {
        let mut nodes = Vec::new();
        while self.peek().is_some_and(|c| c != '|' && c != ')') {
            let node = self.one()?;
            nodes.push(self.repeated(node)?);
        }
        Some(Node::Each(nodes))
    }

    /// `node` with the quantifier that follows it, if one does.
    fn repeated(&mut self, node: Node) -> Option<Node> {
        let (least, most) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => self.count()?,
            _ => return Some(node),
        };
        self.at += 1;
        // `*?` takes as little as it can, which fits the same paths. `*+` never
        // gives back what it took, and does not.
        if !self.take("?") && matches!(self.peek(), Some('*' | '+' | '{')) {
            return None;
        }
        if matches!(node, Node::Start | Node::End) {
            return None;
        }
        Some(Node::Repeat {
            node: Box::new(node),
            least,
            most,
        })
    }

    /// `{2}`, `{2,}` or `{2,5}`, up to the closing brace.
    fn count(&mut self) -> Option<(usize, Option<usize>)> {
        let close = self.rest[self.at..].iter().position(|c| *c == '}')? + self.at;
        let written: String = self.rest[self.at + 1..close].iter().collect();
        let number = |text: &str| {
            let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
            let number = digits.then(|| text.parse().ok()).flatten();
            number.filter(|n| *n <= MAX_COUNT)
        };
        let (least, most) = match written.split_once(',') {
            None => (number(&written)?, Some(number(&written)?)),
            Some((least, "")) => (number(least)?, None),
            Some((least, most)) => (number(least)?, Some(number(most)?)),
        };
        self.at = close;
        most.is_none_or(|most| least <= most)
            .then_some((least, most))
    }

    fn one(&mut self) -> Option<Node> {
        let c = self.peek()?;
        self.at += 1;
        Some(match c {
            '^' => Node::Start,
            '$' => Node::End,
            '\\' if self.take("Z") => Node::End,
            '\\' => Node::One(vec![self.escaped()?], false),
            '.' => Node::One(vec![Item::Range('\n', '\n')], true),
            '(' => self.group()?,
            '[' => self.set()?,
            '*' | '+' | '?' | '{' => return None,
            c => Node::One(vec![Item::Range(c, c)], false),
        })
    }

    /// What follows a backslash.
    fn escaped(&mut self) -> Option<Item> {
        let c = self.peek()?;
        self.at += 1;
        match c {
            'd' | 'w' | 's' => Some(Item::Class(c, false)),
            'D' | 'W' | 'S' => Some(Item::Class(c.to_ascii_lowercase(), true)),
            c if c.is_alphanumeric() => None,
            c => Some(Item::Range(c, c)),
        }
    }

    /// The rest of `(…)`, `(?:…)` or `(?P<name>…)`.
    fn group(&mut self) -> Option<Node> {
        if self.take("?P<") {
            while self.peek()? != '>' {
                self.at += 1;
            }
            self.at += 1;
        } else if !self.take("?:") && self.peek() == Some('?') {
            return None;
        }
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let node = self.any_of()?;
        self.depth -= 1;
        self.take(")").then_some(node)
    }

    /// The rest of `[…]`.
    fn set(&mut self) -> Option<Node> {
        let negated = self.take("^");
        let mut items = Vec::new();
        // A bracket that comes first is one of the characters.
        while items.is_empty() || self.peek()? != ']' {
            let first = self.member()?;
            let ranges =
                self.peek() == Some('-') && self.rest.get(self.at + 1).is_some_and(|c| *c != ']');
            if !ranges {
                items.push(first);
                continue;
            }
            self.at += 1;
            match (first, self.member()?) {
                (Item::Range(from, _), Item::Range(to, _)) if from <= to => {
                    items.push(Item::Range(from, to));
                }
                _ => return None,
            }
        }
        self.at += 1;
        Some(Node::One(items, negated))
    }

    fn member(&mut self) -> Option<Item> {
        let c = self.peek()?;
        self.at += 1;
        match c {
            '\\' => self.escaped(),
            '[' => None,
            c => Some(Item::Range(c, c)),
        }
    }
}

/// Where `node` may end in `text` when it starts at one of `starts`.
fn ends(
    node: &Node,
    text: &[char],
    starts: BTreeSet<usize>,
    steps: &mut usize,
) -> Option<BTreeSet<usize>> {
    *steps = steps.checked_sub(1 + starts.len())?;
    Some(match node {
        Node::One(items, negated) => starts
            .into_iter()
            .filter(|at| {
                text.get(*at)
                    .is_some_and(|c| items.iter().any(|item| item.holds(*c)) != *negated)
            })
            .map(|at| at + 1)
            .collect(),
        Node::Start => starts.into_iter().filter(|at| *at == 0).collect(),
        Node::End => starts.into_iter().filter(|at| *at == text.len()).collect(),
        Node::AnyOf(branches) => {
            let mut all = BTreeSet::new();
            for branch in branches {
                all.append(&mut ends(branch, text, starts.clone(), steps)?);
            }
            all
        }
        Node::Each(nodes) => {
            let mut at = starts;
            for node in nodes {
                if at.is_empty() {
                    break;
                }
                at = ends(node, text, at, steps)?;
            }
            at
        }
        Node::Repeat { node, least, most } => {
            let mut at = starts;
            for _ in 0..*least {
                at = ends(node, text, at, steps)?;
            }
            let mut all = at.clone();
            let mut more = most.map_or(usize::MAX, |most| most - least);
            while more > 0 && !at.is_empty() {
                at = ends(node, text, at, steps)?;
                at.retain(|end| all.insert(*end));
                more -= 1;
            }
            all
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_fits_what_python_finds() {
        for (pattern, fits, not) in [
            (
                r"^api/orders/(?:stats|summary)/$",
                "api/orders/stats/",
                "api/orders/7/",
            ),
            (
                r"^api/orders/(?P<number>[A-Z]+)/$",
                "api/orders/ABC/",
                "api/orders/stats/",
            ),
            (
                r"^api/reports/(?P<y>[0-9]{4})/$",
                "api/reports/2024/",
                "api/reports/24/",
            ),
            (
                r"^(?P<p>[\w-]+)/(?P<i>\d+)(?:/|\.json)?$",
                "orders/7.json",
                "orders/7.xml",
            ),
            (r"orders/stats", "api/orders/stats/", "api/orders/"),
            (r"^a{2,3}$", "aaa", "aaaa"),
            (r"^a{2,}?b\Z", "aaaab", "ab"),
            (r"^[^/]+$", "stats", "a/b"),
            (r"^[]a-c.-]+$", "]b.-", "d"),
            (r"^x\.y$", "x.y", "xzy"),
            (r"^\D\S\W$", "ab-", "1b-"),
            (r"^(a|b?)+c$", "abac", "abd"),
            (r"^$", "", "a"),
        ] {
            let read = Pattern::read(pattern).expect(pattern);
            assert_eq!(read.fits(fits), Some(true), "{pattern} fits {fits}");
            assert_eq!(read.fits(not), Some(false), "{pattern} does not fit {not}");
        }
    }

    #[test]
    fn what_is_not_understood_is_not_read() {
        for pattern in [
            r"^(?!api/).*$",
            r"(?i)^a$",
            r"^(a)\1$",
            r"\bword",
            r"^a++$",
            r"^a{65}$",
            r"^a{x}$",
            r"^[a",
            r"^(a",
            r"^a)",
            r"*a",
            r"^*",
            r"^[b-a]$",
            r"^[\w-z]$",
        ] {
            assert!(Pattern::read(pattern).is_none(), "{pattern}");
        }
        assert!(Pattern::read(&"(".repeat(4000)).is_none());
    }

    #[test]
    fn a_hostile_pattern_ends() {
        let text = format!("{}!", "a".repeat(200));
        assert_ne!(
            Pattern::read("^(a+)+$").expect("read").fits(&text),
            Some(true)
        );
        let nested = (0..40).fold("a?".to_owned(), |inner, _| format!("({inner}){{64}}"));
        let _ = Pattern::read(&nested).expect("read").fits(&text);
    }

    #[test]
    fn the_lead_is_what_every_fit_starts_with() {
        for (pattern, expected) in [
            (r"^api/orders/(?:stats|summary)/$", "api/orders/"),
            (r"^api/v1\.0/\d+$", "api/v1.0/"),
            (r"^api/orders?/$", "api/order"),
            (r"^api/(?!admin|x).*$", ""),
            (r"^(?!api/).*$", ""),
            (r"^api/a$|^b$", ""),
            (r"api/", ""),
            (r"^.*$", ""),
        ] {
            assert_eq!(lead(pattern), expected, "{pattern}");
        }
    }
}
