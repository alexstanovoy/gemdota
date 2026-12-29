//! The parts of PHYS that keep a soft body in shape.
use super::super::body::{Layer, Press, Prism, Side, Span};
use super::*;

impl Reader<'_> {
    /// They come four to a record. Lanes left over at the end repeat an earlier rod.
    pub(super) fn spans(&self) -> Result<Vec<Span>> {
        let mut spans: Vec<Span> = Vec::new();
        let mut known = std::collections::BTreeSet::new();
        for row in self.list("m_SimdRodsAnim")? {
            let lanes = |values: &Value| match values.as_array() {
                Some([a, b, c, d]) => Ok([a.clone(), b.clone(), c.clone(), d.clone()]),
                _ => Err(DecodeError::InvalidFormat("invalid cloth rod lanes")),
            };
            let [from, to] = array(row, "nNode")? else {
                return Err(DecodeError::InvalidFormat("invalid cloth rod ends"));
            };
            let [from, to] = [lanes(from)?, lanes(to)?];
            let weights = lanes(field(row, "f4Weight0")?)?;
            let relax = lanes(field(row, "f4RelaxationFactor")?)?;
            for lane in 0..4 {
                let nodes = [self.node(&from[lane])?, self.node(&to[lane])?];
                if nodes[0] != nodes[1] && known.insert(nodes) {
                    spans.push(Span {
                        nodes,
                        weight: number(&weights[lane])?,
                        relax: number(&relax[lane])?,
                    });
                }
            }
        }
        Ok(spans)
    }

    pub(super) fn prisms(&self, nodes: &[Node]) -> Result<Vec<Prism>> {
        let volumes = self.list("m_PrismVolumes")?;
        let prisms = self.list("m_Prisms")?;
        if volumes.len() != prisms.len() {
            return Err(DecodeError::InvalidFormat("cloth prisms without a volume"));
        }
        prisms
            .iter()
            .zip(volumes)
            .map(|(row, volume)| {
                let corners = self.indices::<6>(row)?;
                let rest = corners.map(|corner| nodes[corner].rest);
                Ok(Prism::new(corners, rest, number(volume)?))
            })
            .collect()
    }

    /// The bones of all ropes. The list starts with where each of them ends in it.
    pub(super) fn ropes(&self, nodes: &[Node]) -> Result<Vec<BoneId>> {
        let count = self.model.get("m_nRopeCount").map(integer).transpose()?;
        let listed = self.list("m_Ropes")?.iter().skip(count.unwrap_or_default());
        let ropes = listed.map(|node| Ok(nodes[self.node(node)?].bone));
        Ok(ropes
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    pub(super) fn sides(&self) -> Result<Vec<Side>> {
        self.list("m_CollisionPlanes")?
            .iter()
            .map(|row| {
                let plane = field(row, "m_Plane")?;
                Ok(Side {
                    parent: self.index(row, "nCtrlParent")?,
                    child: self.index(row, "nChildNode")?,
                    normal: vector(array(plane, "m_vNormal")?)?,
                    offset: scalar(plane, "m_flOffset")?,
                    strength: scalar(row, "flStrength")?.clamp(0.0, 1.0),
                })
            })
            .collect()
    }

    pub(super) fn presses(&self, maps: &[VertexMap]) -> Result<Vec<Press>> {
        self.list("m_Deformers")?
            .iter()
            .map(|row| {
                let layers = array(row, "m_FfdZLayers")?
                    .iter()
                    .map(|layer| {
                        Ok(Layer {
                            height: scalar(layer, "flZin")?,
                            to: scalar(layer, "flZout")?,
                            scale: scalar(layer, "flScale")?,
                            strength: scalar(layer, "flGoalStrength")?.clamp(0.0, 1.0),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let rises = layers
                    .windows(2)
                    .all(|pair| pair[0].height < pair[1].height);
                if layers.is_empty() || !rises {
                    return Err(DecodeError::InvalidFormat("cloth layers out of order"));
                }
                let map = integer(field(row, "m_nVertexMapIndex")?)?;
                if map >= maps.len() {
                    return Err(DecodeError::InvalidFormat("cloth layers without a map"));
                }
                Ok(Press {
                    reference: self.index(row, "m_nReferenceNode")?,
                    map,
                    layers,
                })
            })
            .collect()
    }
}
