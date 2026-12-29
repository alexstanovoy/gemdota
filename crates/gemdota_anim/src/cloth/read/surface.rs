use super::*;

impl Reader<'_> {
    pub(super) fn twists(&self) -> Result<Vec<Twist>> {
        self.list("m_Twists")?
            .iter()
            .map(|record| {
                Ok(Twist {
                    orient: self.index(record, "nNodeOrient")?,
                    end: self.index(record, "nNodeEnd")?,
                    swing: scalar(record, "flSwingRelax")?,
                    twist: scalar(record, "flTwistRelax")?,
                })
            })
            .collect()
    }

    pub(super) fn surface(&self) -> Result<Surface> {
        let tris = self.list("m_Tris")?;
        let quads = self.list("m_Quads")?;
        let mut edges = Vec::new();
        for row in tris {
            let [i, j, k] = array(row, "nNode")? else {
                return Err(DecodeError::InvalidFormat("invalid cloth triangle"));
            };
            let [x, y] = array(row, "v2")? else {
                return Err(DecodeError::InvalidFormat("invalid cloth triangle shape"));
            };
            let w1 = scalar(row, "w1")?;
            let w2 = scalar(row, "w2")?;
            let corners = [
                (self.node(i)?, Vec3::ZERO, 1.0 - w1 - w2),
                (self.node(j)?, Vec3::X * scalar(row, "v1x")?, w1),
                (self.node(k)?, Vec3::new(number(x)?, number(y)?, 0.0), w2),
            ];
            shape(&corners, 0.0, &mut edges)?;
        }
        for row in quads {
            let nodes = array(row, "nNode")?;
            let coords = array(row, "vShape")?;
            if nodes.len() != 4 || coords.len() != 4 {
                return Err(DecodeError::InvalidFormat("invalid cloth quad"));
            }
            let mut corners = [(0, Vec3::ZERO, 0.0); 4];
            for (i, value) in coords.iter().enumerate() {
                let v = value
                    .as_array()
                    .ok_or(DecodeError::InvalidFormat("invalid cloth quad shape"))?;
                if v.len() != 4 {
                    return Err(DecodeError::InvalidFormat("missing cloth quad weights"));
                }
                corners[i] = (self.node(&nodes[i])?, vector(v)?, number(&v[3])?);
            }
            shape(&corners, scalar(row, "flSlack")?, &mut edges)?;
        }
        Ok(Surface {
            counts: [tris.len(), quads.len()],
            edges,
        })
    }
}

/// Rest shapes constrain all pairs, including the diagonals of each quad.
/// Project them with the existing distance solver and authored relative weights.
fn shape(corners: &[(usize, Vec3, f32)], slack: f32, out: &mut Vec<Rod>) -> Result<()> {
    for (i, &(a, pa, wa)) in corners.iter().enumerate() {
        for &(b, pb, wb) in &corners[i + 1..] {
            let sum = wa.max(0.) + wb.max(0.);
            if sum == 0.0 || a == b {
                continue;
            }
            let distance = (pa - pb).length();
            if !distance.is_finite() || !sum.is_finite() || slack < 0.0 {
                return Err(DecodeError::InvalidFormat("invalid cloth surface span"));
            }
            out.push(Rod {
                a,
                b,
                min: (distance - slack).max(0.),
                max: distance + slack,
                weight: wa.max(0.) / sum,
                relax: 1.0,
            });
        }
    }
    Ok(())
}

impl Reader<'_> {
    pub(super) fn indices<const N: usize>(&self, row: &Value) -> Result<[usize; N]> {
        let raw = array(row, "nNode")?;
        if raw.len() != N {
            return Err(DecodeError::InvalidFormat("cloth bending node count"));
        }
        let mut out = [0; N];
        for (dst, v) in out.iter_mut().zip(raw) {
            *dst = self.node(v)?;
        }
        Ok(out)
    }

    fn factors<const N: usize>(&self, row: &Value) -> Result<[f32; N]> {
        let raw = array(row, "flWeight")?;
        if raw.len() != N {
            return Err(DecodeError::InvalidFormat("cloth bending weight count"));
        }
        let mut out = [0.; N];
        for (dst, v) in out.iter_mut().zip(raw) {
            *dst = number(v)?;
        }
        Ok(out)
    }

    pub(super) fn bends(&self) -> Result<Vec<Bend>> {
        self.list("m_KelagerBends")?
            .iter()
            .map(|v| {
                Ok(Bend {
                    nodes: self.indices(v)?,
                    weights: self.factors(v)?,
                    height: scalar(v, "flHeight0")?,
                })
            })
            .collect()
    }

    pub(super) fn axial(&self) -> Result<Vec<Axial>> {
        self.list("m_AxialEdges")?
            .iter()
            .map(|v| {
                Ok(Axial {
                    nodes: self.indices(v)?,
                    weights: self.factors(v)?,
                    distance: scalar(v, "flDist")?,
                    edge: scalar(v, "te")?,
                    opposite: scalar(v, "tv")?,
                })
            })
            .collect()
    }
}
