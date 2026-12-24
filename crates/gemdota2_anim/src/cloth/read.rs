mod body;
mod filter;
mod surface;
use super::*;
use crate::DecodeError;
use heatel::{Resource, kv3::Value, model::ModelRig};

type Result<T> = std::result::Result<T, DecodeError>;

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value> {
    v.get(key)
        .ok_or_else(|| DecodeError::InvalidValue(format!("missing cloth field {key}")))
}
fn array<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    field(v, key)?
        .as_array()
        .ok_or_else(|| DecodeError::InvalidValue(format!("invalid cloth list {key}")))
}
fn number(v: &Value) -> Result<f32> {
    v.as_f64()
        .map(|x| x as f32)
        .filter(|x| x.is_finite())
        .ok_or(DecodeError::InvalidFormat("invalid cloth number"))
}
fn scalar(v: &Value, key: &str) -> Result<f32> {
    number(field(v, key)?)
}
fn vector(values: &[Value]) -> Result<Vec3> {
    let [x, y, z, ..] = values else {
        return Err(DecodeError::InvalidFormat("short cloth vector"));
    };
    Ok(Vec3::new(number(x)?, number(y)?, number(z)?))
}
fn rotation(values: &[Value]) -> Result<Quat> {
    let [x, y, z, w, ..] = values else {
        return Err(DecodeError::InvalidFormat("short cloth quaternion"));
    };
    let q = Quat::from_xyzw(number(x)?, number(y)?, number(z)?, number(w)?);
    if !(q.length_squared() > 0.0 && q.length_squared().is_finite()) {
        return Err(DecodeError::InvalidFormat("degenerate cloth quaternion"));
    }
    Ok(q.normalize())
}
fn transform(row: &Value) -> Result<(Vec3, Quat)> {
    let values = row
        .as_array()
        .ok_or(DecodeError::InvalidFormat("invalid cloth transform"))?;
    Ok((
        vector(values)?,
        rotation(
            values
                .get(4..)
                .ok_or(DecodeError::InvalidFormat("missing cloth rotation"))?,
        )?,
    ))
}
fn integer(v: &Value) -> Result<usize> {
    v.as_u64()
        .and_then(|x| usize::try_from(x).ok())
        .ok_or(DecodeError::InvalidFormat("invalid cloth index"))
}
fn sphere(v: &Value) -> Result<(Vec3, f32)> {
    let raw = v
        .as_array()
        .ok_or(DecodeError::InvalidFormat("invalid cloth sphere"))?;
    let radius = number(
        raw.get(3)
            .ok_or(DecodeError::InvalidFormat("missing sphere radius"))?,
    )?;
    if radius < 0.0 {
        return Err(DecodeError::InvalidFormat("negative cloth radius"));
    }
    Ok((vector(raw)?, radius))
}

struct Reader<'a> {
    model: &'a Value,
    count: usize,
}

impl Reader<'_> {
    fn list(&self, key: &str) -> Result<&[Value]> {
        let Some(value) = self.model.get(key) else {
            return Ok(&[]);
        };
        let list = value
            .as_array()
            .ok_or_else(|| DecodeError::InvalidValue(format!("invalid cloth array {key}")))?;
        if list.len() > 65536 {
            return Err(DecodeError::InvalidValue(format!(
                "cloth array {key} too large"
            )));
        }
        Ok(list)
    }

    fn node(&self, v: &Value) -> Result<usize> {
        let i = integer(v)?;
        if i >= self.count {
            return Err(DecodeError::InvalidValue(format!(
                "cloth node {i} outside {}",
                self.count
            )));
        }
        Ok(i)
    }
    fn index(&self, v: &Value, key: &str) -> Result<usize> {
        self.node(field(v, key)?)
    }
    fn pair(&self, v: &Value) -> Result<[usize; 2]> {
        let [a, b] = array(v, "nNode")? else {
            return Err(DecodeError::InvalidFormat("invalid cloth node pair"));
        };
        Ok([self.node(a)?, self.node(b)?])
    }

    fn nodes(&self, rig: &ModelRig, pinned: usize, driven: usize) -> Result<Vec<Node>> {
        let names = self.list("m_CtrlName")?;
        let masks = self.list("m_TreeCollisionMasks")?;
        let names_by_id = self.list("m_VertexSetNames")?;
        let ids = self.list("m_DynNodeVertexSet")?;
        let poses = self.list("m_InitPose")?;
        let masses = self.list("m_NodeInvMasses")?;
        let integrators = self.list("m_NodeIntegrator")?;
        let radii = self.list("m_NodeCollisionRadii")?;
        if [names, poses, masses, integrators]
            .iter()
            .any(|a| a.len() != self.count)
            || (!radii.is_empty() && radii.len() != self.count - pinned)
        {
            return Err(DecodeError::InvalidFormat(
                "cloth node arrays do not match their declared lengths",
            ));
        }
        let mut nodes = Vec::with_capacity(self.count);
        for i in 0..self.count {
            let (rest, orientation) = transform(&poses[i])?;
            let name = names[i]
                .as_str()
                .ok_or(DecodeError::InvalidFormat("invalid cloth node name"))?;
            let bone = rig
                .bones
                .iter()
                .position(|b| b.name.eq_ignore_ascii_case(name))
                .map(BoneId);
            let ig = &integrators[i];
            let radius = i
                .checked_sub(pinned)
                .and_then(|j| radii.get(j))
                .map(number)
                .transpose()?
                .unwrap_or_default();
            // The collision tree stores its dynamic leaves first.
            let mask = i
                .checked_sub(pinned)
                .and_then(|j| masks.get(j))
                .map(integer)
                .transpose()?
                .unwrap_or(65535);
            let set = i
                .checked_sub(pinned)
                .and_then(|j| ids.get(j))
                .and_then(Value::as_usize)
                .and_then(|id| names_by_id.get(id))
                .and_then(Value::as_i64)
                .map(|token| token as u32);
            nodes.push(Node {
                set,
                collision_mask: u16::try_from(mask)
                    .map_err(|_| DecodeError::InvalidFormat("invalid collision mask"))?,
                bone,
                rest,
                orientation,
                radius,
                dynamic: (pinned..driven).contains(&i) && number(&masses[i])? > 0.0,
                gravity: scalar(ig, "flGravity")?,
                damping: scalar(ig, "flPointDamping")?,
                force: scalar(ig, "flAnimationForceAttraction")?,
                attraction: scalar(ig, "flAnimationVertexAttraction")?,
            });
        }
        for lock in self.list("m_LockToGoal")? {
            nodes[self.node(lock)?].dynamic = false;
        }
        Ok(nodes)
    }

    fn offsets(&self, nodes: &mut [Node]) -> Result<Vec<Offset>> {
        let mut out = Vec::new();
        for key in [
            "m_CtrlOffsets",
            "m_CtrlOsOffsets",
            "m_CtrlSoftOffsets",
            "m_LockToParent",
        ] {
            for row in self.list(key)? {
                let parent = self.index(row, "nCtrlParent")?;
                let child = self.index(row, "nCtrlChild")?;
                let offset = if key == "m_CtrlOsOffsets" {
                    nodes[parent].orientation.inverse() * (nodes[child].rest - nodes[parent].rest)
                } else {
                    vector(array(row, "vOffset")?)?
                };
                let weight = if key == "m_CtrlSoftOffsets" {
                    scalar(row, "flAlpha")?
                } else {
                    1.0
                };
                if key == "m_LockToParent" {
                    nodes[child].dynamic = false
                }
                out.push(Offset {
                    parent,
                    child,
                    offset,
                    weight,
                })
            }
        }
        Ok(out)
    }

    fn colliders(&self, map_count: usize) -> Result<Vec<Collider>> {
        let mut out = Vec::new();
        for (key, tapered) in [("m_TaperedCapsuleRigids", true), ("m_SphereRigids", false)] {
            for row in self.list(key)? {
                let node = self.index(row, "nNode")?;
                let [(a, r0), (b, r1)] = if tapered {
                    let [a, b] = array(row, "vSphere")? else {
                        return Err(DecodeError::InvalidFormat("invalid tapered capsule"));
                    };
                    [sphere(a)?, sphere(b)?]
                } else {
                    [sphere(field(row, "vSphere")?)?; 2]
                };
                out.push(Collider {
                    node,
                    a,
                    b,
                    r0,
                    r1,
                    filter: self.filter(row, map_count)?,
                });
            }
        }
        if self.count * out.len() > 1 << 20 {
            return Err(DecodeError::BudgetExceeded(
                "cloth collision budget exceeded",
            ));
        }
        Ok(out)
    }

    fn fits(&self, len: usize) -> Result<Vec<Fit>> {
        let mut begin = 0;
        let mut fits = Vec::new();
        for row in self.list("m_FitMatrices")? {
            let end = integer(field(row, "nEnd")?)?;
            if end < begin || end > len {
                return Err(DecodeError::InvalidFormat("invalid cloth fit range"));
            }
            let (position, rotation) = transform(field(row, "bone")?)?;
            fits.push(Fit {
                node: self.index(row, "nNode")?,
                weights: begin..end,
                center: vector(array(row, "vCenter")?)?,
                position,
                rotation,
            });
            begin = end;
        }
        Ok(fits)
    }

    fn compile(&self, rig: &ModelRig) -> Result<Cloth> {
        let pinned = integer(field(self.model, "m_nStaticNodes")?)?;
        let driven = self
            .model
            .get("m_nFirstPositionDrivenNode")
            .map(integer)
            .transpose()?;
        if pinned > self.count || driven.is_some_and(|end| pinned > end || end > self.count) {
            return Err(DecodeError::InvalidFormat("invalid cloth node partitions"));
        }
        let mut nodes = self.nodes(rig, pinned, driven.unwrap_or(self.count))?;
        let offsets = self.offsets(&mut nodes)?;
        let follows = self
            .list("m_FollowNodes")?
            .iter()
            .map(|row| {
                Ok(Follow {
                    parent: self.index(row, "nParentNode")?,
                    child: self.index(row, "nChildNode")?,
                    weight: scalar(row, "flWeight")?,
                })
            })
            .collect::<Result<_>>()?;
        let rods = self
            .list("m_Rods")?
            .iter()
            .map(|row| {
                let [a, b] = self.pair(row)?;
                let min = scalar(row, "flMinDist")?;
                let max = scalar(row, "flMaxDist")?;
                if min < 0.0 || max < min {
                    return Err(DecodeError::InvalidFormat("invalid cloth rod interval"));
                }
                Ok(Rod {
                    a,
                    b,
                    min,
                    max,
                    weight: scalar(row, "flWeight0")?,
                    relax: scalar(row, "flRelaxationFactor")?,
                })
            })
            .collect::<Result<_>>()?;
        let bases = self
            .list("m_NodeBases")?
            .iter()
            .map(|row| {
                Ok(Basis {
                    node: self.index(row, "nNode")?,
                    x: [self.index(row, "nNodeX0")?, self.index(row, "nNodeX1")?],
                    y: [self.index(row, "nNodeY0")?, self.index(row, "nNodeY1")?],
                    adjust: rotation(array(row, "qAdjust")?)?,
                })
            })
            .collect::<Result<_>>()?;
        let reverse = self
            .list("m_ReverseOffsets")?
            .iter()
            .map(|row| {
                Ok(Reverse {
                    bone: self.index(row, "nBoneCtrl")?,
                    target: self.index(row, "nTargetNode")?,
                    offset: vector(array(row, "vOffset")?)?,
                })
            })
            .collect::<Result<_>>()?;
        let weights = self
            .list("m_FitWeights")?
            .iter()
            .map(|row| Ok((self.index(row, "nNode")?, scalar(row, "flWeight")?)))
            .collect::<Result<Vec<_>>>()?;
        let limits = self
            .list("m_AnimStrayRadii")?
            .iter()
            .map(|row| {
                let [node, goal] = self.pair(row)?;
                Ok(Stray {
                    node,
                    goal,
                    max: scalar(row, "flMaxDist")?,
                    relax: scalar(row, "flRelaxationFactor")?,
                })
            })
            .collect::<Result<_>>()?;
        let floor_nodes = self
            .list("m_WorldCollisionNodes")?
            .iter()
            .map(|v| self.node(v))
            .collect::<Result<_>>()?;
        let extra = integer(field(self.model, "m_nExtraIterations")?)?;
        if extra > 32 {
            return Err(DecodeError::BudgetExceeded(
                "cloth iteration budget exceeded",
            ));
        }
        let maps = self.vertex_maps()?;
        Ok(Cloth {
            spans: self.spans()?,
            prisms: self.prisms(&nodes)?,
            sides: self.sides()?,
            presses: self.presses(&maps)?,
            ropes: self.ropes(&nodes)?,
            nodes,
            pinned,
            driven,
            offsets,
            follows,
            rods,
            surface: self.surface()?,
            bends: self.bends()?,
            axial: self.axial()?,
            twists: self.twists()?,
            colliders: self.colliders(maps.len())?,
            boxes: self.boxes(maps.len())?,
            maps,
            effects: self.effects()?,
            bases,
            reverse,
            fits: self.fits(weights.len())?,
            weights,
            limits,
            floor_nodes,
            floor_radius: scalar(self.model, "m_flAddWorldCollisionRadius")?,
            iterations: 1 + extra,
        })
    }
}

impl Cloth {
    pub(crate) fn read(resource: &Resource, rig: &ModelRig) -> Result<Option<Self>> {
        let Some(doc) = resource
            .kv3(b"PHYS")
            .transpose()
            .map_err(|e| DecodeError::Resource(e.to_string()))?
        else {
            return Ok(None);
        };
        let Some(model) = doc.root.get("m_pFeModel") else {
            return Ok(None);
        };
        if matches!(model, Value::Null) {
            return Ok(None);
        }
        let count = integer(field(model, "m_nNodeCount")?)?;
        if count == 0 {
            return Ok(None);
        }
        if count > 4096 {
            return Err(DecodeError::BudgetExceeded("cloth node budget exceeded"));
        }
        Reader { model, count }.compile(rig).map(Some)
    }
}

impl Reader<'_> {
    fn effects(&self) -> Result<Vec<ClothEffect>> {
        let mut effects = Vec::new();
        for row in self.list("m_Effects")? {
            let name = field(row, "sName")?
                .as_str()
                .ok_or(DecodeError::InvalidFormat("invalid cloth effect name"))?;
            let p = field(row, "m_Params")?;
            let vertex_map = p.get("VertexMap").and_then(Value::as_i64).map(|v| v as u32);
            let action = match integer(field(row, "nType")?)? {
                1 => ClothAction::Wind {
                    strength: vector(array(p, "Strength")?)?,
                    transfer: scalar(p, "AirToCloth")?,
                    // Older ones do not say it. The game takes that for the space of the world.
                    local: p.get("LocalSpace").map(number).transpose()?.unwrap_or(0.0) != 0.0,
                },
                3 => ClothAction::Stiffen {
                    strength: scalar(p, "Stiffness")?,
                    overlay: p
                        .get("BoneOverlay")
                        .map(number)
                        .transpose()?
                        .unwrap_or_default(),
                },
                _ => continue,
            };
            let turbulence = if matches!(action, ClothAction::Wind { .. }) {
                let layers = p
                    .get("Vortices")
                    .and_then(Value::as_array)
                    .unwrap_or_default();
                if layers.len() > 256 {
                    return Err(DecodeError::BudgetExceeded("too many cloth vortex layers"));
                }
                let vortices = layers
                    .iter()
                    .map(|v| {
                        Ok(Vortex {
                            max_speed: scalar(v, "MaxSpeed")?,
                            max_cell: scalar(v, "MaxCell")?,
                        })
                    })
                    .collect::<Result<_>>()?;
                Some(Turbulence {
                    choppiness: scalar(p, "Choppiness")?,
                    vortices,
                })
            } else {
                None
            };
            effects.push(ClothEffect {
                turbulence,
                name: name.to_owned(),
                vertex_map,
                action,
            });
        }
        Ok(effects)
    }
}
