//! The byte code of a material parameter that changes with time, such as `frac(float2(0.2, 0.85) *
//! time())`. Only what the backdrops of portraits ask for is known: arithmetic, `frac`, `floatN`
//! and `time`.

use gemdota2_assets::material::{Material, Value};

/// More than any expression of the game nests.
const MAX_STACK: usize = 16;

const RETURN: u8 = 0x00;
const FUNCTION: u8 = 0x06;
const FLOAT: u8 = 0x07;
const ADD: u8 = 0x13;
const SUBTRACT: u8 = 0x14;
const MULTIPLY: u8 = 0x15;
const DIVIDE: u8 = 0x16;
const NEGATE: u8 = 0x18;

const FRAC: u16 = 0x03;
const FLOAT4: u16 = 0x18;
const FLOAT3: u16 = 0x19;
const FLOAT2: u16 = 0x1A;
const TIME: u16 = 0x1B;

type Vector = [f64; 4];

#[derive(Default)]
struct Stack(Vec<Vector>);

impl Stack {
    fn push(&mut self, value: Vector) -> Option<()> {
        let fits = self.0.len() < MAX_STACK;
        fits.then(|| self.0.push(value))
    }

    fn map(&mut self, of: impl Fn(f64) -> f64) -> Option<()> {
        let value = self.0.pop()?;
        self.push(value.map(of))
    }

    fn join(&mut self, of: impl Fn(f64, f64) -> f64) -> Option<()> {
        let [right, left] = [self.0.pop()?, self.0.pop()?];
        self.push([0, 1, 2, 3].map(|axis| of(left[axis], right[axis])))
    }

    /// Makes one vector of the last `count` numbers.
    fn gather(&mut self, count: usize) -> Option<()> {
        let mut vector = Vector::default();
        for axis in (0..count).rev() {
            vector[axis] = self.0.pop()?[0];
        }
        self.push(vector)
    }

    fn call(&mut self, function: u16, seconds: f64) -> Option<()> {
        match function {
            FRAC => self.map(|x| x - libm::floor(x)),
            FLOAT2 => self.gather(2),
            FLOAT3 => self.gather(3),
            FLOAT4 => self.gather(4),
            TIME => self.push([seconds; 4]),
            _ => None,
        }
    }
}

/// A vector of a material as it is `seconds` in, if it changes with time, or else as it is authored.
pub(crate) fn vector_at(material: &Material, name: &str, seconds: f64) -> Option<[f32; 4]> {
    let named = || material.parameters.iter().rev().filter(|p| p.name == name);
    let moving = named().find_map(|p| match &p.value {
        Value::Dynamic(code) => evaluate(code, seconds),
        _ => None,
    });
    let authored = || {
        named().find_map(|p| match p.value {
            Value::Vector(vector) => Some(vector),
            _ => None,
        })
    };
    moving.or_else(authored)
}

/// What `code` comes to at `seconds`, or nothing if it is malformed or asks for more than is known.
fn evaluate(code: &[u8], seconds: f64) -> Option<[f32; 4]> {
    let mut stack = Stack::default();
    let mut rest = code;
    while let Some((&operation, operands)) = rest.split_first() {
        rest = operands;
        match operation {
            RETURN => break,
            FLOAT => {
                let (bytes, after) = rest.split_first_chunk()?;
                stack.push([f64::from(f32::from_le_bytes(*bytes)); 4])?;
                rest = after;
            }
            FUNCTION => {
                let (bytes, after) = rest.split_first_chunk()?;
                stack.call(u16::from_le_bytes(*bytes), seconds)?;
                rest = after;
            }
            ADD => stack.join(|a, b| a + b)?,
            SUBTRACT => stack.join(|a, b| a - b)?,
            MULTIPLY => stack.join(|a, b| a * b)?,
            DIVIDE => stack.join(|a, b| a / b)?,
            NEGATE => stack.map(|x| -x)?,
            _ => return None,
        }
    }
    let [value] = stack.0[..] else {
        return None;
    };
    let value = value.map(|x| x as f32);
    value.iter().all(|x| x.is_finite()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `frac(float2(0.2, 0.85) * time())`, as `portraitbackground_motion_swoops.vmat_c` has it.
    const SCROLL: [u8; 21] = [
        7, 205, 204, 76, 62, 7, 154, 153, 89, 63, 6, 26, 0, 6, 27, 0, 21, 6, 3, 0, 0,
    ];

    #[test]
    fn a_scroll_goes_on_at_its_speed_and_starts_over_after_every_whole_texture() {
        let at = |seconds| {
            let [u, v, ..] = evaluate(&SCROLL, seconds).expect("a known expression");
            [u, v].map(|x| (x * 1000.0).round() / 1000.0)
        };
        assert_eq!(at(0.0), [0.0, 0.0]);
        assert_eq!(at(1.0), [0.2, 0.85]);
        assert_eq!(at(2.0), [0.4, 0.7]);
        assert_eq!(at(-1.0), [0.8, 0.15]);
        assert_eq!(at(20_001.0), [0.2, 0.85]);
    }

    #[test]
    fn a_malformed_or_unknown_expression_has_no_value() {
        for end in 1..SCROLL.len() - 1 {
            let cut = evaluate(&SCROLL[..end], 1.0);
            // After the first number, the vector and the product there is one value.
            let is_whole = [5, 13, 17].contains(&end);
            assert_eq!(cut.is_some(), is_whole, "cut after {end} bytes");
        }
        let divided_by_zero = [7, 0, 0, 128, 63, 7, 0, 0, 0, 0, DIVIDE];
        for code in [
            &[][..],
            &[0x1D, 1, 2, 3, 4],
            &[FUNCTION, 0, 0],
            &divided_by_zero,
        ] {
            assert_eq!(evaluate(code, 1.0), None, "{code:?}");
        }
        let deep = [FLOAT, 0, 0, 0, 0].repeat(MAX_STACK + 1);
        assert_eq!(evaluate(&deep, 1.0), None);
    }
}
