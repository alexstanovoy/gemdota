//! The byte code of a material parameter that changes with time, such as `frac(float2(0.2, 0.85) *
//! time())`. Only what the backdrops of portraits ask for is known: arithmetic, `frac`, `floatN`
//! and `time`.

use gemdota2_assets::material::{ExprFunction, ExprOpcode, Material, Value};

/// More than any expression of the game nests.
const MAX_STACK: usize = 16;
/// Those of the game have 21.
const MAX_EXPRESSION_BYTES: usize = 1024;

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

    fn call(&mut self, function: ExprFunction, seconds: f64) -> Option<()> {
        match function {
            ExprFunction::Frac => self.map(|x| x - libm::floor(x)),
            ExprFunction::Float2 => self.gather(2),
            ExprFunction::Float3 => self.gather(3),
            ExprFunction::Float4 => self.gather(4),
            ExprFunction::Time => self.push([seconds; 4]),
        }
    }
}

/// The first two numbers of a vector of a material as it is `seconds` in, if it changes with time, or
/// else as it is authored.
pub(crate) fn pair_at(material: &Material, name: &str, seconds: f64) -> Option<[f32; 2]> {
    let named = || material.parameters.iter().rev().filter(|p| p.name == name);
    let moving = named().find_map(|p| match &p.value {
        Value::Dynamic(code) => evaluate(code, seconds),
        _ => None,
    });
    let authored = || {
        named().find_map(|p| match p.value {
            Value::Vector([x, y, ..]) => Some([x, y]),
            _ => None,
        })
    };
    moving.or_else(authored)
}

/// The first two numbers of what `code` comes to at `seconds`, or nothing if it is malformed, too long
/// or asks for more than is known. The other two may be anything, as `float2(1, 2) / float2(4, 5)`
/// divides zero by zero there.
fn evaluate(code: &[u8], seconds: f64) -> Option<[f32; 2]> {
    if code.len() > MAX_EXPRESSION_BYTES {
        return None;
    }
    let mut stack = Stack::default();
    let mut rest = code;
    while let Some((&operation, operands)) = rest.split_first() {
        rest = operands;
        match ExprOpcode::from_byte(operation)? {
            ExprOpcode::Return => break,
            ExprOpcode::Float => {
                let (bytes, after) = rest.split_first_chunk()?;
                stack.push([f64::from(f32::from_le_bytes(*bytes)); 4])?;
                rest = after;
            }
            ExprOpcode::Function => {
                let (bytes, after) = rest.split_first_chunk()?;
                let func = ExprFunction::from_u16(u16::from_le_bytes(*bytes))?;
                stack.call(func, seconds)?;
                rest = after;
            }
            ExprOpcode::Add => stack.join(|a, b| a + b)?,
            ExprOpcode::Subtract => stack.join(|a, b| a - b)?,
            ExprOpcode::Multiply => stack.join(|a, b| a * b)?,
            ExprOpcode::Divide => stack.join(|a, b| a / b)?,
            ExprOpcode::Negate => stack.map(|x| -x)?,
            _ => return None,
        }
    }
    let [[x, y, ..]] = stack.0[..] else {
        return None;
    };
    let pair = [x, y].map(|x| x as f32);
    pair.iter().all(|x| x.is_finite()).then_some(pair)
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
            let place = evaluate(&SCROLL, seconds).expect("a known expression");
            place.map(|x| (x * 1000.0).round() / 1000.0)
        };
        assert_eq!(at(0.0), [0.0, 0.0]);
        assert_eq!(at(1.0), [0.2, 0.85]);
        assert_eq!(at(2.0), [0.4, 0.7]);
        assert_eq!(at(-1.0), [0.8, 0.15]);
        assert_eq!(at(20_001.0), [0.2, 0.85]);
    }

    fn number(value: f32) -> Vec<u8> {
        let mut code = vec![ExprOpcode::Float as u8];
        code.extend(value.to_le_bytes());
        code
    }

    #[test]
    fn two_numbers_are_divided_by_two_others_whatever_becomes_of_the_rest_of_the_vector() {
        let pair = |a, b| {
            [
                number(a),
                number(b),
                vec![ExprOpcode::Function as u8, ExprFunction::Float2 as u8, 0],
            ]
            .concat()
        };
        let code = [
            pair(1.0, 2.0),
            pair(4.0, 5.0),
            vec![ExprOpcode::Divide as u8],
        ]
        .concat();
        assert_eq!(evaluate(&code, 0.0), Some([0.25, 0.4]));
    }

    #[test]
    fn an_expression_longer_than_any_of_the_game_has_no_value() {
        let negated = |bytes: usize| {
            let mut code = number(1.0);
            code.resize(bytes, ExprOpcode::Negate as u8);
            evaluate(&code, 0.0)
        };
        assert_eq!(negated(MAX_EXPRESSION_BYTES), Some([-1.0; 2]));
        assert_eq!(negated(MAX_EXPRESSION_BYTES + 1), None);
    }

    #[test]
    fn a_malformed_or_unknown_expression_has_no_value() {
        for end in 1..SCROLL.len() - 1 {
            let cut = evaluate(&SCROLL[..end], 1.0);
            // After the first number, the vector and the product there is one value.
            let is_whole = [5, 13, 17].contains(&end);
            assert_eq!(cut.is_some(), is_whole, "cut after {end} bytes");
        }
        let divided_by_zero = [7, 0, 0, 128, 63, 7, 0, 0, 0, 0, ExprOpcode::Divide as u8];
        for code in [
            &[][..],
            &[0x1D, 1, 2, 3, 4],
            &[ExprOpcode::Function as u8, 0, 0],
            &divided_by_zero,
        ] {
            assert_eq!(evaluate(code, 1.0), None, "{code:?}");
        }
        let deep = [ExprOpcode::Float as u8, 0, 0, 0, 0].repeat(MAX_STACK + 1);
        assert_eq!(evaluate(&deep, 1.0), None);
    }
}
