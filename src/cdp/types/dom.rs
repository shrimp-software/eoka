//! Dom domain protocol types.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMGetDocument {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pierce: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct DOMGetDocumentResult {
    #[serde(default)]
    pub root: DOMNode,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMNode {
    #[serde(default)]
    pub node_id: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMQuerySelector {
    pub node_id: i32,
    pub selector: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMQuerySelectorResult {
    #[serde(default)]
    pub node_id: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMQuerySelectorAll {
    pub node_id: i32,
    pub selector: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMQuerySelectorAllResult {
    #[serde(default)]
    pub node_ids: Vec<i32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct DOMGetBoxModelResult {
    #[serde(default)]
    pub model: BoxModel,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BoxModel {
    #[serde(default)]
    pub content: Vec<f64>,
}

impl BoxModel {
    /// Center of the content quad, or `None` if the box model is degenerate.
    pub(crate) fn try_center(&self) -> Option<(f64, f64)> {
        Quad::from_slice(&self.content).map(|quad| quad.center())
    }
}

/// A CDP quad: four corners as `[x1, y1, x2, y2, x3, y3, x4, y4]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Quad(pub [f64; 8]);

impl Quad {
    /// The first quad in `points`, or `None` if it holds fewer than eight values.
    pub(crate) fn from_slice(points: &[f64]) -> Option<Self> {
        points.get(..8)?.try_into().ok().map(Self)
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.0.iter().all(|value| value.is_finite())
    }

    /// Whether the quad encloses no usable area (or its area is not finite).
    pub(crate) fn is_degenerate(&self) -> bool {
        let q = &self.0;
        // Shoelace sum: twice the signed area.
        let area = (0..4)
            .map(|i| {
                let next = (i + 1) % 4;
                q[i * 2] * q[next * 2 + 1] - q[next * 2] * q[i * 2 + 1]
            })
            .sum::<f64>();
        !area.is_finite() || area.abs() < 1e-8
    }

    pub(crate) fn center(&self) -> (f64, f64) {
        let q = &self.0;
        (
            (q[0] + q[2] + q[4] + q[6]) / 4.0,
            (q[1] + q[3] + q[5] + q[7]) / 4.0,
        )
    }

    /// Axis-aligned bounds as `(min_x, min_y, max_x, max_y)`, covering
    /// rotated and transformed quads.
    pub(crate) fn bounds(&self) -> (f64, f64, f64, f64) {
        let q = &self.0;
        let xs = [q[0], q[2], q[4], q[6]];
        let ys = [q[1], q[3], q[5], q[7]];
        (
            xs.iter().copied().fold(f64::INFINITY, f64::min),
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        )
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMRequestNode {
    pub object_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DOMRequestNodeResult {
    #[serde(default)]
    pub node_id: i32,
}

#[cfg(test)]
mod tests {
    use super::Quad;

    const SQUARE: Quad = Quad([0.0, 0.0, 10.0, 0.0, 10.0, 20.0, 0.0, 20.0]);

    #[test]
    fn quad_from_slice_needs_eight_values() {
        assert_eq!(Quad::from_slice(&[0.0; 7]), None);
        assert_eq!(Quad::from_slice(&SQUARE.0), Some(SQUARE));
        let mut longer = SQUARE.0.to_vec();
        longer.push(99.0);
        assert_eq!(Quad::from_slice(&longer), Some(SQUARE));
    }

    #[test]
    fn quad_center_and_bounds() {
        assert_eq!(SQUARE.center(), (5.0, 10.0));
        assert_eq!(SQUARE.bounds(), (0.0, 0.0, 10.0, 20.0));
        // A diamond (rotated square) is bounded by its extreme corners.
        let diamond = Quad([5.0, 0.0, 10.0, 5.0, 5.0, 10.0, 0.0, 5.0]);
        assert_eq!(diamond.center(), (5.0, 5.0));
        assert_eq!(diamond.bounds(), (0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn quad_finiteness_and_degeneracy() {
        assert!(SQUARE.is_finite());
        assert!(!SQUARE.is_degenerate());
        let mut nan = SQUARE;
        nan.0[3] = f64::NAN;
        assert!(!nan.is_finite());
        assert!(nan.is_degenerate());
        let line = Quad([0.0, 0.0, 10.0, 0.0, 10.0, 0.0, 0.0, 0.0]);
        assert!(line.is_finite());
        assert!(line.is_degenerate());
        let huge = Quad([0.0, 0.0, f64::MAX, 0.0, f64::MAX, f64::MAX, 0.0, f64::MAX]);
        assert!(huge.is_degenerate());
    }
}
