use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LayoutNode {
    Leaf {
        #[serde(rename = "paneId")]
        pane_id: String,
    },
    Split {
        direction: SplitDirection,
        children: Vec<LayoutNode>,
        sizes: Vec<f64>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SplitterRect {
    pub path: Vec<usize>,
    pub index: usize,
    pub direction: SplitDirection,
    pub rect: Rect,
    pub extent: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutRects {
    pub panes: HashMap<String, Rect>,
    pub splitters: Vec<SplitterRect>,
}

impl LayoutNode {
    pub fn leaf(pane_id: impl Into<String>) -> Self {
        Self::Leaf {
            pane_id: pane_id.into(),
        }
    }

    pub fn pane_ids(&self) -> Vec<String> {
        match self {
            Self::Leaf { pane_id } => vec![pane_id.clone()],
            Self::Split { children, .. } => children.iter().flat_map(Self::pane_ids).collect(),
        }
    }

    /// Returns the neighboring pane in reading order, wrapping at either end.
    pub fn adjacent_pane(&self, pane_id: &str, step: i32) -> Option<String> {
        let ids = self.pane_ids();
        if ids.is_empty() {
            return None;
        }
        let index = ids.iter().position(|id| id == pane_id);
        let next = match index {
            None => 0,
            Some(index) => (index as i64 + step as i64).rem_euclid(ids.len() as i64) as usize,
        };
        Some(ids[next].clone())
    }

    /// Inserts `new_pane_id` next to `pane_id`, sharing that pane's extent.
    pub fn split_pane(&self, pane_id: &str, side: Side, new_pane_id: impl Into<String>) -> Self {
        let direction = match side {
            Side::Left | Side::Right => SplitDirection::Row,
            Side::Up | Side::Down => SplitDirection::Column,
        };
        let before = matches!(side, Side::Left | Side::Up);
        let new_pane_id = new_pane_id.into();
        self.split_visit(pane_id, direction, before, &new_pane_id)
    }

    fn split_visit(
        &self,
        pane_id: &str,
        direction: SplitDirection,
        before: bool,
        new_pane_id: &str,
    ) -> Self {
        match self {
            Self::Leaf {
                pane_id: current_id,
            } => {
                if current_id != pane_id {
                    return self.clone();
                }
                let added = Self::leaf(new_pane_id);
                let current = self.clone();
                let children = if before {
                    vec![added, current]
                } else {
                    vec![current, added]
                };
                Self::Split {
                    direction,
                    children,
                    sizes: vec![0.5, 0.5],
                }
            }
            Self::Split {
                direction: current_direction,
                children,
                sizes,
            } => {
                if let Some(index) = children
                    .iter()
                    .position(|child| matches!(child, Self::Leaf { pane_id: id } if id == pane_id))
                {
                    if *current_direction == direction {
                        let mut new_children = children.clone();
                        let mut new_sizes = sizes.clone();
                        let half = new_sizes[index] / 2.0;
                        new_sizes[index] = half;
                        let at = if before { index } else { index + 1 };
                        new_children.insert(at, Self::leaf(new_pane_id));
                        new_sizes.insert(at, half);
                        return Self::Split {
                            direction: *current_direction,
                            children: new_children,
                            sizes: new_sizes,
                        };
                    }
                }
                Self::Split {
                    direction: *current_direction,
                    children: children
                        .iter()
                        .map(|child| child.split_visit(pane_id, direction, before, new_pane_id))
                        .collect(),
                    sizes: sizes.clone(),
                }
            }
        }
    }

    /// Removes a pane; returns `None` if it was the only pane.
    pub fn remove_pane(&self, pane_id: &str) -> Option<Self> {
        match self {
            Self::Leaf {
                pane_id: current_id,
            } => (current_id != pane_id).then(|| self.clone()),
            Self::Split {
                direction,
                children,
                sizes,
            } => {
                let mut kept_children = Vec::with_capacity(children.len());
                let mut kept_sizes = Vec::with_capacity(sizes.len());
                for (index, child) in children.iter().enumerate() {
                    if let Some(kept) = child.remove_pane(pane_id) {
                        kept_children.push(kept);
                        if let Some(size) = sizes.get(index) {
                            kept_sizes.push(*size);
                        }
                    }
                }
                match kept_children.len() {
                    0 => None,
                    1 => kept_children.pop(),
                    _ => Some(Self::normalize_split(*direction, kept_children, kept_sizes)),
                }
            }
        }
    }

    fn normalize_split(direction: SplitDirection, children: Vec<Self>, sizes: Vec<f64>) -> Self {
        let mut flat_children = Vec::new();
        let mut flat_sizes = Vec::new();
        for (index, child) in children.into_iter().enumerate() {
            let size = sizes.get(index).copied().unwrap_or(f64::NAN);
            match child {
                Self::Split {
                    direction: child_direction,
                    children: grandchildren,
                    sizes: child_sizes,
                } if child_direction == direction => {
                    let total = child_sizes.iter().sum::<f64>();
                    let total = if total == 0.0 { 1.0 } else { total };
                    for (grand_index, grandchild) in grandchildren.into_iter().enumerate() {
                        flat_children.push(grandchild);
                        flat_sizes.push(
                            size * child_sizes.get(grand_index).copied().unwrap_or(f64::NAN)
                                / total,
                        );
                    }
                }
                other => {
                    flat_children.push(other);
                    flat_sizes.push(size);
                }
            }
        }
        let total = flat_sizes.iter().sum::<f64>();
        let total = if total == 0.0 { 1.0 } else { total };
        Self::Split {
            direction,
            children: flat_children,
            sizes: flat_sizes.into_iter().map(|size| size / total).collect(),
        }
    }

    /// Resizes a split boundary identified by child-index path and boundary index.
    pub fn resize_split(&self, path: &[usize], index: usize, delta: f64, min_size: f64) -> Self {
        if path.is_empty() {
            let Self::Split {
                direction,
                children,
                sizes,
            } = self
            else {
                return self.clone();
            };
            if index + 1 >= sizes.len() {
                return self.clone();
            }
            let low = min_size - sizes[index];
            let high = sizes[index + 1] - min_size;
            if low > high {
                return self.clone();
            }
            let applied = delta.max(low).min(high);
            if applied == 0.0 {
                return self.clone();
            }
            let mut new_sizes = sizes.clone();
            new_sizes[index] += applied;
            new_sizes[index + 1] -= applied;
            return Self::Split {
                direction: *direction,
                children: children.clone(),
                sizes: new_sizes,
            };
        }
        let Self::Split {
            direction,
            children,
            sizes,
        } = self
        else {
            return self.clone();
        };
        let head = path[0];
        let Some(child) = children.get(head) else {
            return self.clone();
        };
        let resized = child.resize_split(&path[1..], index, delta, min_size);
        if resized == *child {
            return self.clone();
        }
        let mut new_children = children.clone();
        new_children[head] = resized;
        Self::Split {
            direction: *direction,
            children: new_children,
            sizes: sizes.clone(),
        }
    }

    pub fn layout_rects(&self) -> LayoutRects {
        fn walk(node: &LayoutNode, rect: Rect, path: &mut Vec<usize>, out: &mut LayoutRects) {
            match node {
                LayoutNode::Leaf { pane_id } => {
                    out.panes.insert(pane_id.clone(), rect);
                }
                LayoutNode::Split {
                    direction,
                    children,
                    sizes,
                } => {
                    let row = *direction == SplitDirection::Row;
                    let mut offset = 0.0;
                    for (index, child) in children.iter().enumerate() {
                        let size = sizes.get(index).copied().unwrap_or(f64::NAN);
                        let child_rect = if row {
                            Rect {
                                x: rect.x + rect.w * offset,
                                y: rect.y,
                                w: rect.w * size,
                                h: rect.h,
                            }
                        } else {
                            Rect {
                                x: rect.x,
                                y: rect.y + rect.h * offset,
                                w: rect.w,
                                h: rect.h * size,
                            }
                        };
                        path.push(index);
                        walk(child, child_rect, path, out);
                        path.pop();
                        offset += size;
                        if index + 1 < children.len() {
                            out.splitters.push(SplitterRect {
                                path: path.clone(),
                                index,
                                direction: *direction,
                                rect: if row {
                                    Rect {
                                        x: rect.x + rect.w * offset,
                                        y: rect.y,
                                        w: 0.0,
                                        h: rect.h,
                                    }
                                } else {
                                    Rect {
                                        x: rect.x,
                                        y: rect.y + rect.h * offset,
                                        w: rect.w,
                                        h: 0.0,
                                    }
                                },
                                extent: if row { rect.w } else { rect.h },
                            });
                        }
                    }
                }
            }
        }
        let mut out = LayoutRects::default();
        walk(
            self,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            &mut Vec::new(),
            &mut out,
        );
        out
    }
}
