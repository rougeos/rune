// Copyright 2023 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

use accesskit::{Rect, Role};

use crate::node::NodeRef;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilterResult {
    Include,
    ExcludeNode,
    ExcludeSubtree,
}

fn common_filter_base(node: &NodeRef) -> Option<FilterResult> {
    common_filter_base_with_hidden(node, || node.is_hidden())
}

// `is_hidden` is asked only when the node is not focused, as before; it must
// give `node.is_hidden()`.
fn common_filter_base_with_hidden(
    node: &NodeRef,
    is_hidden: impl FnOnce() -> bool,
) -> Option<FilterResult> {
    if node.is_focused() {
        return Some(FilterResult::Include);
    }

    if is_hidden() {
        return Some(FilterResult::ExcludeSubtree);
    }

    // Graft nodes are transparent containers pointing to a subtree
    if node.is_graft() {
        return Some(FilterResult::ExcludeNode);
    }

    let role = node.role();
    if role == Role::GenericContainer || role == Role::TextRun {
        return Some(FilterResult::ExcludeNode);
    }

    None
}

fn common_filter_without_parent_checks(node: &NodeRef) -> FilterResult {
    common_filter_base(node).unwrap_or(FilterResult::Include)
}

fn is_first_sibling_in_parent_bbox<'a>(
    mut siblings: impl Iterator<Item = NodeRef<'a>>,
    parent_bbox: Rect,
) -> bool {
    siblings.next().is_some_and(|sibling| {
        sibling
            .bounding_box()
            .is_some_and(|bbox| !bbox.intersect(parent_bbox).is_empty())
    })
}

pub fn common_filter(node: &NodeRef) -> FilterResult {
    // A node is hidden if it or any ancestor has the hidden flag. Walk to the
    // root once and keep the depth of the farthest flagged node: the node at
    // depth `d` on this path is hidden exactly when `d` is at most that depth.
    // Asking `is_hidden` at each level of the recursion below, and for each
    // ancestor `filtered_parent` visits, walked to the root again every time.
    let mut farthest_hidden = None;
    let mut depth = 0;
    let mut current = *node;
    loop {
        if current.data().is_hidden() {
            farthest_hidden = Some(depth);
        }
        match current.parent() {
            Some(parent) => {
                current = parent;
                depth += 1;
            }
            None => break,
        }
    }
    common_filter_at(node, 0, farthest_hidden)
}

fn common_filter_at(node: &NodeRef, depth: usize, farthest_hidden: Option<usize>) -> FilterResult {
    let is_hidden_at = |depth: usize| farthest_hidden.is_some_and(|farthest| depth <= farthest);

    if let Some(result) = common_filter_base_with_hidden(node, || is_hidden_at(depth)) {
        return result;
    }

    if let Some(parent) = node.parent() {
        if common_filter_at(&parent, depth + 1, farthest_hidden) == FilterResult::ExcludeSubtree {
            return FilterResult::ExcludeSubtree;
        }
    }

    // `node.filtered_parent(&common_filter_without_parent_checks)`, with the
    // ancestors' hidden state taken from the walk above.
    let filtered_parent = {
        let mut found = None;
        let mut current = node.parent();
        let mut current_depth = depth + 1;
        while let Some(candidate) = current {
            let result = common_filter_base_with_hidden(&candidate, || is_hidden_at(current_depth))
                .unwrap_or(FilterResult::Include);
            if result == FilterResult::Include {
                found = Some(candidate);
                break;
            }
            current = candidate.parent();
            current_depth += 1;
        }
        found
    };

    if let Some(parent) = filtered_parent {
        if parent.clips_children() {
            // If the parent clips its children, then exclude this subtree
            // if this child's bounding box isn't inside the parent's bounding
            // box, and if the previous or next filtered sibling isn't inside
            // the parent's bounding box either. The latter condition is meant
            // to allow off-screen items to be seen by consumers so they can be
            // scrolled into view.
            if let Some(bbox) = node.bounding_box() {
                if let Some(parent_bbox) = parent.bounding_box() {
                    if bbox.intersect(parent_bbox).is_empty()
                        && !(is_first_sibling_in_parent_bbox(
                            node.following_filtered_siblings(&common_filter_without_parent_checks),
                            parent_bbox,
                        ) || is_first_sibling_in_parent_bbox(
                            node.preceding_filtered_siblings(&common_filter_without_parent_checks),
                            parent_bbox,
                        ))
                    {
                        return FilterResult::ExcludeSubtree;
                    }
                }
            }
        }
    }

    FilterResult::Include
}

pub fn common_filter_with_root_exception(node: &NodeRef) -> FilterResult {
    if node.is_root() {
        return FilterResult::Include;
    }
    common_filter(node)
}

#[cfg(test)]
mod tests {
    use accesskit::{Node, NodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate};
    use alloc::vec;

    use super::{
        FilterResult::{self, *},
        common_filter, common_filter_with_root_exception,
    };
    use crate::tests::nid;

    #[track_caller]
    fn assert_filter_result(expected: FilterResult, tree: &crate::Tree, id: NodeId) {
        assert_eq!(
            expected,
            common_filter(&tree.state().node_by_id(nid(id)).unwrap())
        );
    }

    #[test]
    fn normal() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::Window);
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), Node::new(Role::Button)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let tree = crate::Tree::new(update, false);
        assert_filter_result(Include, &tree, NodeId(1));
    }

    #[test]
    fn hidden() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::Window);
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), {
                    let mut node = Node::new(Role::Button);
                    node.set_hidden();
                    node
                }),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let tree = crate::Tree::new(update, false);
        assert_filter_result(ExcludeSubtree, &tree, NodeId(1));
    }

    #[test]
    fn hidden_but_focused() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::Window);
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), {
                    let mut node = Node::new(Role::Button);
                    node.set_hidden();
                    node
                }),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(1),
        };
        let tree = crate::Tree::new(update, true);
        assert_filter_result(Include, &tree, NodeId(1));
    }

    #[test]
    fn generic_container() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::GenericContainer);
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), Node::new(Role::Button)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let tree = crate::Tree::new(update, false);
        assert_filter_result(ExcludeNode, &tree, NodeId(0));
        assert_eq!(
            Include,
            common_filter_with_root_exception(&tree.state().node_by_id(nid(NodeId(0))).unwrap())
        );
        assert_filter_result(Include, &tree, NodeId(1));
    }

    #[test]
    fn hidden_parent() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::GenericContainer);
                    node.set_hidden();
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), Node::new(Role::Button)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let tree = crate::Tree::new(update, false);
        assert_filter_result(ExcludeSubtree, &tree, NodeId(0));
        assert_filter_result(ExcludeSubtree, &tree, NodeId(1));
    }

    #[test]
    fn hidden_parent_but_focused() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::GenericContainer);
                    node.set_hidden();
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), Node::new(Role::Button)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(1),
        };
        let tree = crate::Tree::new(update, true);
        assert_filter_result(ExcludeSubtree, &tree, NodeId(0));
        assert_filter_result(Include, &tree, NodeId(1));
    }

    #[test]
    fn text_run() {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::TextInput);
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), Node::new(Role::TextRun)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let tree = crate::Tree::new(update, false);
        assert_filter_result(ExcludeNode, &tree, NodeId(1));
    }

    fn clipped_children_test_tree() -> crate::Tree {
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::ScrollView);
                    node.set_clips_children();
                    node.set_bounds(Rect::new(0.0, 0.0, 30.0, 30.0));
                    node.set_children(vec![
                        NodeId(1),
                        NodeId(2),
                        NodeId(3),
                        NodeId(4),
                        NodeId(5),
                        NodeId(6),
                        NodeId(7),
                        NodeId(8),
                        NodeId(9),
                        NodeId(10),
                        NodeId(11),
                    ]);
                    node
                }),
                (NodeId(1), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, -30.0, 30.0, -20.0));
                    node
                }),
                (NodeId(2), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, -20.0, 30.0, -10.0));
                    node
                }),
                (NodeId(3), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, -10.0, 30.0, 0.0));
                    node
                }),
                (NodeId(4), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_hidden();
                    node
                }),
                (NodeId(5), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, 0.0, 30.0, 10.0));
                    node
                }),
                (NodeId(6), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, 10.0, 30.0, 20.0));
                    node
                }),
                (NodeId(7), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, 20.0, 30.0, 30.0));
                    node
                }),
                (NodeId(8), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_hidden();
                    node
                }),
                (NodeId(9), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, 30.0, 30.0, 40.0));
                    node
                }),
                (NodeId(10), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, 40.0, 30.0, 50.0));
                    node
                }),
                (NodeId(11), {
                    let mut node = Node::new(Role::Unknown);
                    node.set_bounds(Rect::new(0.0, 50.0, 30.0, 60.0));
                    node
                }),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        crate::Tree::new(update, false)
    }

    #[test]
    fn clipped_children_excluded_above() {
        let tree = clipped_children_test_tree();
        assert_filter_result(ExcludeSubtree, &tree, NodeId(1));
        assert_filter_result(ExcludeSubtree, &tree, NodeId(2));
    }

    #[test]
    fn clipped_children_included_above() {
        let tree = clipped_children_test_tree();
        assert_filter_result(Include, &tree, NodeId(3));
    }

    #[test]
    fn clipped_children_hidden() {
        let tree = clipped_children_test_tree();
        assert_filter_result(ExcludeSubtree, &tree, NodeId(4));
        assert_filter_result(ExcludeSubtree, &tree, NodeId(8));
    }

    #[test]
    fn clipped_children_visible() {
        let tree = clipped_children_test_tree();
        assert_filter_result(Include, &tree, NodeId(5));
        assert_filter_result(Include, &tree, NodeId(6));
        assert_filter_result(Include, &tree, NodeId(7));
    }

    #[test]
    fn clipped_children_included_below() {
        let tree = clipped_children_test_tree();
        assert_filter_result(Include, &tree, NodeId(9));
    }

    #[test]
    fn clipped_children_excluded_below() {
        let tree = clipped_children_test_tree();
        assert_filter_result(ExcludeSubtree, &tree, NodeId(10));
        assert_filter_result(ExcludeSubtree, &tree, NodeId(11));
    }

    #[test]
    fn graft_node() {
        use accesskit::Uuid;

        let subtree_id = TreeId(Uuid::from_u128(1));
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(0), {
                    let mut node = Node::new(Role::Window);
                    node.set_children(vec![NodeId(1)]);
                    node
                }),
                (NodeId(1), {
                    let mut node = Node::new(Role::GenericContainer);
                    node.set_tree_id(subtree_id);
                    node
                }),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let tree = crate::Tree::new(update, false);
        assert_filter_result(ExcludeNode, &tree, NodeId(1));
    }
}

// The filter as published before the walk above was introduced, kept as the
// reference: over generated trees, `common_filter` must give the same result
// for every node.
#[cfg(test)]
mod same_as_reference {
    use accesskit::{Affine, Node, NodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate, Uuid};
    use alloc::{vec, vec::Vec};

    use super::{FilterResult, common_filter, common_filter_with_root_exception};
    use crate::node::NodeRef;
    use crate::tree::{ChangeHandler, Tree};

    fn reference_base(node: &NodeRef) -> Option<FilterResult> {
        if node.is_focused() {
            return Some(FilterResult::Include);
        }
        if node.is_hidden() {
            return Some(FilterResult::ExcludeSubtree);
        }
        if node.is_graft() {
            return Some(FilterResult::ExcludeNode);
        }
        let role = node.role();
        if role == Role::GenericContainer || role == Role::TextRun {
            return Some(FilterResult::ExcludeNode);
        }
        None
    }

    fn reference_without_parent_checks(node: &NodeRef) -> FilterResult {
        reference_base(node).unwrap_or(FilterResult::Include)
    }

    fn reference_first_sibling_in_parent_bbox<'a>(
        mut siblings: impl Iterator<Item = NodeRef<'a>>,
        parent_bbox: Rect,
    ) -> bool {
        siblings.next().is_some_and(|sibling| {
            sibling
                .bounding_box()
                .is_some_and(|bbox| !bbox.intersect(parent_bbox).is_empty())
        })
    }

    fn reference_filter(node: &NodeRef) -> FilterResult {
        if let Some(result) = reference_base(node) {
            return result;
        }
        if let Some(parent) = node.parent() {
            if reference_filter(&parent) == FilterResult::ExcludeSubtree {
                return FilterResult::ExcludeSubtree;
            }
        }
        if let Some(parent) = node.filtered_parent(&reference_without_parent_checks) {
            if parent.clips_children() {
                if let Some(bbox) = node.bounding_box() {
                    if let Some(parent_bbox) = parent.bounding_box() {
                        if bbox.intersect(parent_bbox).is_empty()
                            && !(reference_first_sibling_in_parent_bbox(
                                node.following_filtered_siblings(&reference_without_parent_checks),
                                parent_bbox,
                            ) || reference_first_sibling_in_parent_bbox(
                                node.preceding_filtered_siblings(&reference_without_parent_checks),
                                parent_bbox,
                            ))
                        {
                            return FilterResult::ExcludeSubtree;
                        }
                    }
                }
            }
        }
        FilterResult::Include
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            // xorshift64*
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn chance(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
        fn coord(&mut self) -> f64 {
            self.below(400) as f64
        }
    }

    #[derive(Clone, Copy)]
    enum Shape {
        // Each node the child of the one before: as deep as the tree is long.
        Chain,
        // A root with many children, a few of them with children of their own.
        Wide,
        // Mostly deep, with branches.
        Random,
    }

    #[derive(Clone, Copy)]
    enum Hidden {
        Nowhere,
        Root,
        Middle,
        Leaf,
        Anywhere,
    }

    const ROLES: [Role; 7] = [
        Role::GenericContainer,
        Role::TextRun,
        Role::Button,
        Role::Group,
        Role::Label,
        Role::ListItem,
        Role::ScrollView,
    ];

    struct Generated {
        // (tree id, root, node count) for the root tree and for a grafted subtree, if any.
        trees: Vec<(TreeId, usize)>,
    }

    fn parents_for(shape: Shape, count: usize, rng: &mut Rng) -> Vec<usize> {
        let mut parents = vec![0; count];
        for (i, parent) in parents.iter_mut().enumerate().skip(1) {
            *parent = match shape {
                Shape::Chain => i - 1,
                Shape::Wide => {
                    if i < count / 2 || rng.chance(60) {
                        0
                    } else {
                        1 + rng.below(count / 2 - 1)
                    }
                }
                Shape::Random => {
                    if rng.chance(70) {
                        i - 1
                    } else {
                        rng.below(i)
                    }
                }
            };
        }
        parents
    }

    fn nodes_for(
        parents: &[usize],
        hidden: Hidden,
        rng: &mut Rng,
        root_role: Role,
        next_graft: &mut u128,
        grafts: &mut Vec<TreeId>,
    ) -> Vec<(NodeId, Node)> {
        let count = parents.len();
        let mut children: Vec<Vec<NodeId>> = vec![Vec::new(); count];
        for (i, &parent) in parents.iter().enumerate().skip(1) {
            children[parent].push(NodeId(i as u64));
        }
        // Depth of each node, to put a hidden flag in the middle of the deepest path.
        let mut depth = vec![0usize; count];
        for i in 1..count {
            depth[i] = depth[parents[i]] + 1;
        }
        let deepest = (0..count).max_by_key(|&i| depth[i]).unwrap_or(0);
        let mut path = vec![deepest];
        while *path.last().unwrap() != 0 {
            let last = *path.last().unwrap();
            path.push(parents[last]);
        }
        let leaves: Vec<usize> = (0..count).filter(|&i| children[i].is_empty()).collect();
        let mut flagged = vec![false; count];
        match hidden {
            Hidden::Nowhere => {}
            Hidden::Root => flagged[0] = true,
            Hidden::Middle => flagged[path[path.len() / 2]] = true,
            Hidden::Leaf => flagged[leaves[rng.below(leaves.len())]] = true,
            Hidden::Anywhere => {
                for flag in flagged.iter_mut() {
                    *flag = rng.chance(8);
                }
            }
        }
        let mut nodes = Vec::with_capacity(count);
        for i in 0..count {
            let role = if i == 0 {
                root_role
            } else {
                ROLES[rng.below(ROLES.len())]
            };
            let mut node = Node::new(role);
            if !children[i].is_empty() {
                node.set_children(children[i].clone());
            } else if i != 0 && rng.chance(4) {
                let tree_id = TreeId(Uuid::from_u128(*next_graft));
                *next_graft += 1;
                node.set_tree_id(tree_id);
                grafts.push(tree_id);
            }
            if flagged[i] {
                node.set_hidden();
            }
            if rng.chance(30) {
                node.set_clips_children();
            }
            if rng.chance(85) {
                let (x, y) = (rng.coord(), rng.coord());
                let (w, h) = (1.0 + rng.coord() / 4.0, 1.0 + rng.coord() / 4.0);
                node.set_bounds(Rect::new(x, y, x + w, y + h));
            }
            if rng.chance(10) {
                node.set_transform(Affine::translate((rng.coord() - 200.0, rng.coord() - 200.0)));
            }
            nodes.push((NodeId(i as u64), node));
        }
        nodes
    }

    struct NoChanges;

    impl ChangeHandler for NoChanges {
        fn node_added(&mut self, _: &NodeRef) {}
        fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
        fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
        fn node_removed(&mut self, _: &NodeRef) {}
    }

    fn generate(seed: u64, shape: Shape, hidden: Hidden, count: usize) -> (Tree, Generated) {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut next_graft = 1u128;
        let mut grafts = Vec::new();
        let parents = parents_for(shape, count, &mut rng);
        let mut nodes = nodes_for(
            &parents,
            hidden,
            &mut rng,
            Role::Window,
            &mut next_graft,
            &mut grafts,
        );
        // A graft node cannot have the focus before its subtree is pushed.
        let focus = match rng.below(count) {
            i if nodes[i].1.tree_id().is_some() => NodeId(0),
            i => NodeId(i as u64),
        };
        if rng.chance(20) {
            let target = rng.below(count);
            nodes[focus.0 as usize]
                .1
                .set_active_descendant(NodeId(target as u64));
        }
        let mut tree = Tree::new(
            TreeUpdate {
                nodes,
                tree: Some(TreeInfo::new(NodeId(0))),
                tree_id: TreeId::ROOT,
                focus,
            },
            rng.chance(80),
        );
        let mut trees = vec![(TreeId::ROOT, count)];
        // Graft a subtree under the first graft node, so walks cross into the root tree.
        if let Some(&tree_id) = grafts.first() {
            let sub_count = 1 + rng.below(count.min(24));
            let sub_parents = parents_for(Shape::Random, sub_count, &mut rng);
            let sub_hidden = if rng.chance(50) {
                Hidden::Nowhere
            } else {
                Hidden::Anywhere
            };
            let sub_nodes = nodes_for(
                &sub_parents,
                sub_hidden,
                &mut rng,
                Role::Document,
                &mut next_graft,
                &mut Vec::new(),
            );
            let sub_focus = NodeId(rng.below(sub_count) as u64);
            tree.update_and_process_changes(
                TreeUpdate {
                    nodes: sub_nodes,
                    tree: Some(TreeInfo::new(NodeId(0))),
                    tree_id,
                    focus: sub_focus,
                },
                &mut NoChanges,
            );
            trees.push((tree_id, sub_count));
        }
        (tree, Generated { trees })
    }

    #[test]
    fn same_result_for_every_node() {
        let shapes = [
            (Shape::Chain, 2),
            (Shape::Chain, 64),
            (Shape::Wide, 120),
            (Shape::Random, 40),
            (Shape::Random, 300),
        ];
        let hiddens = [
            Hidden::Nowhere,
            Hidden::Root,
            Hidden::Middle,
            Hidden::Leaf,
            Hidden::Anywhere,
        ];
        let mut compared = 0usize;
        let mut seen = [0usize; 3];
        let mut excluded_while_shown = 0usize;
        let mut hidden_but_included = 0usize;
        for seed in 1..=60u64 {
            for &(shape, count) in &shapes {
                for &hidden in &hiddens {
                    let (tree, generated) = generate(seed, shape, hidden, count);
                    let state = tree.state();
                    for &(tree_id, nodes) in &generated.trees {
                        for i in 0..nodes {
                            let node = state
                                .node_by_tree_local_id(NodeId(i as u64), tree_id)
                                .unwrap();
                            let expected = reference_filter(&node);
                            assert_eq!(
                                common_filter(&node),
                                expected,
                                "seed {seed}, node {i} of tree {tree_id:?}"
                            );
                            let with_root = if node.is_root() {
                                FilterResult::Include
                            } else {
                                expected
                            };
                            assert_eq!(common_filter_with_root_exception(&node), with_root);
                            compared += 1;
                            seen[expected as usize] += 1;
                            if expected == FilterResult::ExcludeSubtree && !node.is_hidden() {
                                excluded_while_shown += 1;
                            }
                            if expected == FilterResult::Include && node.is_hidden() {
                                hidden_but_included += 1;
                            }
                        }
                    }
                }
            }
        }
        // The generated trees reach every outcome and both exceptions: a node
        // cut by a clipping ancestor while not hidden, and a hidden node kept
        // because it has the focus.
        assert!(compared > 100_000, "{compared}");
        assert!(seen.iter().all(|&n| n > 0), "{seen:?}");
        assert!(excluded_while_shown > 0);
        assert!(hidden_but_included > 0);
    }
}
