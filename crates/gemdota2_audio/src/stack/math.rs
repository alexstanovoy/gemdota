//! Scalar, vector and speaker arithmetic in millionths. Only media and the
//! final mix use floating point.
use super::{
    Port,
    run::{Evaluation, Inputs, State},
};
use crate::{
    draw::select,
    space::{clamp, difference, div, length, mul},
    time::UNIT,
};

pub(super) fn binary(op: &str, a: i64, b: i64) -> Option<i64> {
    Some(match op {
        "set" => a,
        "invert" => UNIT.saturating_sub(a),
        "add" => a.saturating_add(b),
        "sub" => a.saturating_sub(b),
        "mult" => mul(a, b),
        "div" => div(a, b),
        "mod" => a.checked_rem(b).unwrap_or(0),
        "min" => a.min(b),
        "max" => a.max(b),
        "equal" => flag(a == b),
        "not_equal" => flag(a != b),
        "less_than" => flag(a < b),
        "greater_than" => flag(a > b),
        "less_than_or_equal" => flag(a <= b),
        "greater_than_or_equal" => flag(a >= b),
        _ => return None,
    })
}
pub(super) fn flag(v: bool) -> i64 {
    i64::from(v) * UNIT
}

fn remap(n: i64, from: i64, to: i64, a: i64, b: i64, use_max: bool) -> i64 {
    if from == to {
        return if use_max { b } else { a };
    }
    let t = div(n.saturating_sub(from), to.saturating_sub(from)).clamp(0, UNIT);
    a.saturating_add(mul(b.saturating_sub(a), t))
}

fn curve(value: i64, points: &[[i64; 2]]) -> i64 {
    let Some(first) = points.first() else {
        return 0;
    };
    if value <= first[0] {
        return first[1];
    }
    for [[x, y], [next, end]] in points.array_windows() {
        if value <= *next && next > x {
            return remap(value, *x, *next, *y, *end, false);
        }
    }
    points.last().expect("non-empty curve")[1]
}

/// Inverse distance at a 36-unit reference for 60 dB. Evaluate the fractional
/// power of ten as exp(x ln(10)) on [0, ln(10)], with integer intermediates.
fn falloff(level: i64, distance: i64) -> i64 {
    if level <= 0 {
        return 0;
    }
    let exponent = (level.clamp(0, 240 * UNIT) - 60 * UNIT) / 20;
    let power = exponent.div_euclid(UNIT);
    let x = i128::from(exponent.rem_euclid(UNIT)) * 2_302_585_093 / i128::from(UNIT);
    let mut term = 1_000_000_000_i128;
    let mut total = term;
    for i in 1..=18 {
        term = term * x / (1_000_000_000 * i);
        total += term;
    }
    let mut reference = 36 * total;
    if power < 0 {
        reference /= 10_i128.pow(power.unsigned_abs() as u32);
    } else {
        reference *= 10_i128.pow(power as u32);
    }
    let reference = clamp(reference / 1000);
    div(reference, distance.max(reference))
}

pub(super) fn eval(
    kind: &str,
    i: &Inputs<'_>,
    state: &mut State,
    id: u64,
    draw: u64,
    now: i64,
    out: &mut Evaluation,
) -> Option<Port> {
    let n = |k| i.num(k);
    let (a, b, value) = (n("input1"), n("input2"), n("input"));
    let op = i.text("apply");
    let answer = match kind {
        "math_float" => {
            if matches!(i.get("input1"), Some(Port::Elapsed(_))) {
                out.deadline(now, b);
            }
            binary(op, a, b)?
        }
        "math_func_float" if i.text("function") == "fabs" => a.saturating_abs(),
        "ctrl_switch_float" | "ctrl_switch_float3" | "ctrl_switch_speakers" => {
            let field = if i.yes("input_switch") {
                "input2"
            } else {
                "input1"
            };
            return Some(i.get(field).cloned().unwrap_or_default());
        }
        "ctrl_switch3_float" | "ctrl_switch3_string" => {
            let keys = if i.get("input0").is_some() {
                ["input0", "input1", "input2"]
            } else {
                ["input1", "input2", "input3"]
            };
            return Some(
                i.get(keys[(n("input_index") / UNIT).clamp(0, 2) as usize])
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        "math_accumulate12_float" => {
            let initial = match op {
                "mult" => UNIT,
                "add" => 0,
                _ => return None,
            };
            [
                "input1", "input2", "input3", "input4", "input5", "input6", "input7", "input8",
                "input9", "input10", "input11", "input12",
            ]
            .iter()
            .try_fold(initial, |v, key| binary(op, v, i.or(key, initial)))?
        }
        "math_curve_2d_4knot" => curve(
            value,
            &[
                [n("input_X1"), n("input_Y1")],
                [n("input_X2"), n("input_Y2")],
                [n("input_X3"), n("input_Y3")],
                [n("input_X4"), n("input_Y4")],
            ],
        ),
        "math_curve_2d" => {
            let Port::List(rows) = i.field(i.text("public_field_name"))? else {
                return None;
            };
            spline(rows, value)?
        }
        "math_remap_float" => {
            let max = n("input_max");
            if matches!(i.get("input"), Some(Port::Elapsed(_))) {
                out.deadline(now, max);
            }
            remap(
                value,
                n("input_min"),
                max,
                n("input_map_min"),
                n("input_map_max"),
                i.yes("default_to_max"),
            )
        }
        "math_delta" => value.saturating_sub(state.scalars.insert(id, value).unwrap_or(0)),
        "math_filter_float" => {
            let limit = mul(
                n("input_max_velocity").max(0),
                now.saturating_sub(state.last).max(0),
            );
            let old = state.scalars.entry(id).or_insert(value);
            *old = value.clamp(old.saturating_sub(limit), old.saturating_add(limit));
            *old
        }
        "math_random_float" | "math_randomize_float" => {
            let (base, lo, hi) = if kind == "math_random_float" {
                (0_i64, n("input_min"), n("input_max"))
            } else {
                (value, n("input_rand_min"), n("input_rand_max"))
            };
            let width = hi.saturating_sub(lo).max(0) as u64;
            let draw = base
                .saturating_add(lo)
                .saturating_add(select(draw, width) as i64);
            if i.yes("round_to_int") {
                draw.div_euclid(UNIT).saturating_mul(UNIT)
            } else {
                draw
            }
        }
        "math_speakers" => {
            let left = i
                .stereo("input1")
                .unwrap_or([n("left_front"), n("right_front")]);
            let right = i.stereo("input2").unwrap_or([b; 2]);
            return Some(Port::Stereo([
                binary(op, left[0], right[0])?,
                binary(op, left[1], right[1])?,
            ]));
        }
        "util_float_to_speakers" => return Some(Port::Stereo([value; 2])),
        "math_float3" => {
            let x = i.vector("input1");
            let y = i.vector("input2");
            return Some(Port::Vector([
                binary(op, x[0], y[0])?,
                binary(op, x[1], y[1])?,
                binary(op, x[2], y[2])?,
            ]));
        }
        "math_scale_float3" => return Some(Port::Vector(i.vector("input1").map(|v| mul(v, b)))),
        "math_normalize_vec3" => {
            let v = i.vector("input");
            return Some(Port::Vector(v.map(|x| div(x, length(v)))));
        }
        "calc_distance" => length(difference(
            i.vector("input_position1"),
            i.vector("input_position2"),
        )),
        "calc_falloff" => falloff(n("input_level"), n("input_distance")),
        "util_timer_ramp" => {
            let start = n("input_start_value");
            if i.yes("input_stop") {
                state.scalars.remove(&id);
            } else if i.yes("input_start") {
                state.scalars.entry(id).or_insert(now);
            }
            if let Some(&since) = state.scalars.get(&id) {
                let duration = n("input_duration");
                out.deadline(now, since.saturating_add(duration));
                remap(
                    now.saturating_sub(since),
                    0,
                    duration,
                    start,
                    n("input_end_value"),
                    true,
                )
            } else {
                start
            }
        }
        _ => return None,
    };
    Some(Port::Number(answer))
}

/// A six-column Source curve specifies distance, gain, two slopes and the
/// incoming/outgoing tangent modes. Mode 3 links a handle to the opposite one.
fn spline(rows: &[Port], x: i64) -> Option<i64> {
    let at = |index: usize| -> Option<[i64; 6]> {
        let Port::List(row) = rows.get(index)? else {
            return None;
        };
        if row.len() < 2 {
            return None;
        }
        Some(std::array::from_fn(|n| {
            row.get(n).and_then(Port::number).unwrap_or(0)
        }))
    };
    let mut a = at(0)?;
    if x <= a[0] {
        return Some(a[1]);
    }
    for index in 1..rows.len() {
        let b = at(index)?;
        if x > b[0] {
            a = b;
            continue;
        }
        let width = b[0].checked_sub(a[0])?;
        if width <= 0 {
            return None;
        }
        let slope =
            |p: [i64; 6], q: [i64; 6]| div(q[1].saturating_sub(p[1]), q[0].saturating_sub(p[0]));
        let tangent = |n: usize, knot: [i64; 6], mut side: usize| {
            if knot[4 + side] == 3 * UNIT {
                side = 1 - side;
            }
            let before = n.checked_sub(1).and_then(at).unwrap_or(knot);
            let after = at(n + 1).unwrap_or(knot);
            match knot[4 + side] / UNIT {
                0 if side == 0 => Some(slope(before, knot)),
                0 => Some(slope(knot, after)),
                1 => Some(slope(before, after)),
                2 => Some(knot[2 + side]),
                5 => Some(0),
                _ => None,
            }
        };
        let out = tangent(index - 1, a, 1)?;
        let incoming = tangent(index, b, 0)?;
        let t = div(x - a[0], width);
        let u = UNIT - t;
        let smooth = mul(mul(t, t), 3 * UNIT - 2 * t);
        let slopes = mul(mul(t, u), mul(out, u).saturating_sub(mul(incoming, t)));
        let y = a[1]
            .saturating_add(mul(b[1].saturating_sub(a[1]), smooth))
            .saturating_add(mul(width, slopes));
        return Some(y);
    }
    Some(a[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cubic_curve_distinguishes_an_explicit_horizontal_tangent_from_linear() {
        let knot = |x, y, slope, mode| {
            Port::List([x, y, slope, slope, mode, mode].map(Port::Number).into())
        };
        let rows = [knot(0, 0, 0, 2 * UNIT), knot(UNIT, UNIT, 0, 2 * UNIT)];
        assert_eq!(spline(&rows, UNIT / 4), Some(156250));
        assert_eq!(spline(&rows, UNIT), Some(UNIT));
        assert_eq!(spline(&rows, UNIT * 2), Some(UNIT));
        let linear = [knot(0, 0, 0, 0), knot(UNIT, UNIT, 0, 0)];
        assert_eq!(spline(&linear, UNIT / 4), Some(250000));
    }
}
