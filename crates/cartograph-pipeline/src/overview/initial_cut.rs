//! The Architecture Overview's first screen: which groups start expanded.
//!
//! **Experimental (ADR-0025, proposed; slice R-5).** 13.1 §6 with the R-3.2
//! rules A and C (§14.3). Computed here, from the tree, so every client shows
//! the same first screen. No route serves it yet (R-6).
//!
//! # The policy
//!
//! Two parameters, both **provisional** (D4, decided at R-10 from the
//! 1280×800 and 1920×1080 screenshots, then confirmed by the owner):
//!
//! - **N, the budget:** the most displayed elements (groups plus symbols) the
//!   initial cut aims for.
//! - **K, the child threshold:** the most elements one group may reveal when
//!   it is expanded *automatically*. A person's expansion is never limited.
//!
//! A group is **auto-expandable** only when it holds mapped code (weight =
//! parts + requests > 0) and expanding it reveals something. Expanding
//! anything else would replace a visible group with nothing (rule C, and
//! rule A for top-level groups).
//!
//! 1. **Small graphs.** Expand every auto-expandable group reachable from
//!    the root through auto-expandable groups. If that shows at most N
//!    elements, it is the initial cut. *Clarifies §6 step 1* ("if
//!    `Totals.nodes ≤ N`, expand everything"): expanding a hollow project or
//!    a weight-0 folder would hide it, which rules A and C forbid, so those
//!    stay collapsed and count as elements.
//! 2. **Rule A, the floor.** Otherwise start from the repository's children
//!    (the `<Kind>` groups are among them). Their count is the **floor**: no
//!    valid initial cut shows fewer without hiding one. If the floor exceeds
//!    N, the initial cut is the start set itself, `over_budget`, and nothing
//!    is hidden, folded or synthesised.
//! 3. **Structural pass**, when the repository has a project. Repeatedly
//!    expand the first displayed **folder** that has a project beneath it,
//!    is auto-expandable (rule C), reveals at most K elements and keeps the
//!    total within N, in the order (weight descending, id ascending).
//!    Projects are never auto-expanded (§6 step 5).
//! 4. **Fallback pass**, only when there is no project at all: the same loop
//!    over displayed folders, then files.
//!
//! Every order is by weight and group index; indices follow ids, so nothing
//! depends on hashing or insertion order.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{GroupIndex, GroupKind, OverviewIndex};

/// K: 13.1 §6's provisional value. **Not a product decision** (D4, R-10).
pub const PROVISIONAL_CHILD_THRESHOLD: usize = 12;

/// N: a provisional budget measured in R-5 on the four datasets. **Not a
/// product decision** (D4, R-10).
pub const PROVISIONAL_BUDGET: usize = 30;

/// The initial cut's parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InitialCutParams {
    /// N.
    pub budget: usize,
    /// K.
    pub child_threshold: usize,
}

impl Default for InitialCutParams {
    fn default() -> Self {
        Self {
            budget: PROVISIONAL_BUDGET,
            child_threshold: PROVISIONAL_CHILD_THRESHOLD,
        }
    }
}

/// Which step of the policy decided the cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialCutStep {
    /// Step 1: everything with mapped code is expanded.
    Full,
    /// Step 2: the floor exceeds the budget; only the start set is shown.
    OverBudget,
    /// Step 3: the structural pass.
    Structural,
    /// Step 4: the fallback pass, in a repository with no project.
    Fallback,
}

/// The first screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitialCut {
    /// The expanded groups, sorted; the repository is implied and not
    /// listed. A valid Form 1 cut: closed under ancestors.
    pub expanded: Vec<GroupIndex>,
    /// The groups the policy expanded, in the order it expanded them.
    pub auto_expanded: Vec<GroupIndex>,
    /// N, as used.
    pub budget: usize,
    /// K, as used.
    pub child_threshold: usize,
    /// The start set's size: the repository's children.
    pub floor: usize,
    /// Whether the floor exceeds the budget.
    pub over_budget: bool,
    /// How many elements the cut displays.
    pub elements: usize,
    /// The step that decided it.
    pub step: InitialCutStep,
}

/// Per-group figures the policy reads.
struct Facts {
    /// Elements expanding the group would display ([`GroupCounts::revealed`]).
    ///
    /// [`GroupCounts::revealed`]: super::GroupCounts::revealed
    revealed: Vec<usize>,
    /// parts + requests: mapped code under the group.
    weight: Vec<usize>,
    /// Whether a project lies strictly beneath the group.
    project_beneath: Vec<bool>,
}

impl Facts {
    fn of(index: &OverviewIndex) -> Self {
        let n = index.groups.len();
        let revealed = index.groups.iter().map(|g| g.counts.revealed).collect();
        let weight = index
            .groups
            .iter()
            .map(|g| g.counts.parts.total + g.counts.requests.total().total)
            .collect();
        let mut project_beneath = vec![false; n];
        for g in index.groups.iter().rev() {
            if let Some(p) = g.parent {
                project_beneath[p] |= project_beneath[g.index] || g.kind == GroupKind::Project;
            }
        }
        Self {
            revealed,
            weight,
            project_beneath,
        }
    }

    fn auto_expandable(&self, g: GroupIndex) -> bool {
        self.weight[g] > 0 && self.revealed[g] > 0
    }
}

impl OverviewIndex {
    /// What the start set shows: the repository's children. The least any
    /// cut can show without hiding a top-level item (rule A).
    #[must_use]
    pub fn floor(&self) -> usize {
        self.groups.first().map_or(0, |root| root.counts.revealed)
    }

    /// The first screen under the given K and N (**experimental**, R-5).
    #[must_use]
    pub fn initial_cut(&self, params: InitialCutParams) -> InitialCut {
        let facts = Facts::of(self);
        let floor = self.floor();
        let done = |expanded: &[bool], auto: Vec<GroupIndex>, elements, step| InitialCut {
            expanded: (1..expanded.len()).filter(|&g| expanded[g]).collect(),
            auto_expanded: auto,
            budget: params.budget,
            child_threshold: params.child_threshold,
            floor,
            over_budget: floor > params.budget,
            elements,
            step,
        };

        // Step 1: everything with mapped code.
        let (full, auto, elements) = self.full_expansion(&facts);
        if elements <= params.budget {
            return done(&full, auto, elements, InitialCutStep::Full);
        }

        let mut expanded = vec![false; self.groups.len()];
        if let Some(root) = expanded.first_mut() {
            *root = true;
        }
        // Step 2: rule A.
        if floor > params.budget {
            return done(&expanded, Vec::new(), floor, InitialCutStep::OverBudget);
        }

        // Steps 3 and 4.
        let structural = self.groups.iter().any(|g| g.kind == GroupKind::Project);
        let eligible = |g: GroupIndex| -> Option<u8> {
            if !facts.auto_expandable(g) || facts.revealed[g] > params.child_threshold {
                return None;
            }
            match self.groups[g].kind {
                GroupKind::Folder if !structural || facts.project_beneath[g] => Some(0),
                GroupKind::File if !structural => Some(1),
                _ => None,
            }
        };
        // Highest priority first: rank, then weight descending, then index
        // (id) ascending.
        let mut queue = BinaryHeap::new();
        let push = |queue: &mut BinaryHeap<_>, g: GroupIndex| {
            if let Some(rank) = eligible(g) {
                queue.push((Reverse(rank), facts.weight[g], Reverse(g)));
            }
        };
        for &child in self.groups.first().map_or(&[][..], |r| &r.children) {
            push(&mut queue, child);
        }
        let mut elements = floor;
        let mut auto = Vec::new();
        // Elements only grow (an eligible group reveals at least one), so a
        // candidate that does not fit now never will: popping in order is
        // §6's "expand the first that qualifies, repeat".
        while let Some((_, _, Reverse(g))) = queue.pop() {
            let after = elements - 1 + facts.revealed[g];
            if after > params.budget {
                continue;
            }
            expanded[g] = true;
            elements = after;
            auto.push(g);
            for &child in &self.groups[g].children {
                push(&mut queue, child);
            }
        }
        let step = if structural {
            InitialCutStep::Structural
        } else {
            InitialCutStep::Fallback
        };
        done(&expanded, auto, elements, step)
    }

    /// Step 1's cut: every auto-expandable group whose parent is expanded,
    /// top-down. Returns the flags, the groups in index order, and the
    /// element count.
    fn full_expansion(&self, facts: &Facts) -> (Vec<bool>, Vec<GroupIndex>, usize) {
        let mut expanded = vec![false; self.groups.len()];
        let mut auto = Vec::new();
        let mut elements = 0;
        for g in &self.groups {
            let parent_expanded = g.parent.is_none_or(|p| expanded[p]);
            if !parent_expanded {
                continue;
            }
            if g.parent.is_none() || facts.auto_expandable(g.index) {
                expanded[g.index] = true;
                if g.parent.is_some() {
                    auto.push(g.index);
                }
                // Its own nodes become symbols.
                elements += facts.revealed[g.index] - g.children.len();
            } else {
                elements += 1;
            }
        }
        (expanded, auto, elements)
    }
}
