//! The small functions a PDF uses to work out colours: those of a gradient, and
//! the mix of inks for a spot colour.

use lopdf::{Document, Object};

use crate::read::{get, number, numbers, resolve};

pub enum Function {
    /// A table of values between which it goes in a straight line.
    Sampled { domain: Vec<f64>, range: Vec<f64>, size: Vec<usize>, encode: Vec<f64>, decode: Vec<f64>, samples: Vec<f64> },
    /// From one colour to another, along a curve.
    Exponential { domain: Vec<f64>, c0: Vec<f64>, c1: Vec<f64>, n: f64 },
    /// Others one after another.
    Stitching { domain: Vec<f64>, functions: Vec<Function>, bounds: Vec<f64>, encode: Vec<f64> },
    /// A little program.
    Program { domain: Vec<f64>, range: Vec<f64>, code: Vec<Op> },
    /// Several with one output each.
    Each(Vec<Function>),
}

/// Most values a table may have.
const MOST_SAMPLES: usize = 50_000_000;

impl Function {
    /// A function, or a list of them that each give one output.
    pub fn parse(doc: &Document, object: &Object) -> Option<Self> {
        let object = resolve(doc, object);
        if let Ok(list) = object.as_array() {
            return list.iter().map(|one| Self::parse(doc, one)).collect::<Option<Vec<_>>>().map(Self::Each);
        }
        let (dict, stream) = match object {
            Object::Dictionary(dict) => (dict, None),
            Object::Stream(stream) => (&stream.dict, Some(stream)),
            _ => return None,
        };
        let list = |key: &[u8]| get(doc, dict, key).map(|o| numbers(doc, o));
        let domain = list(b"Domain").filter(|d| d.len() >= 2 && d.len() % 2 == 0)?;
        match get(doc, dict, b"FunctionType").and_then(number)? as i64 {
            0 => {
                let data = stream?.decompressed_content().unwrap_or_else(|_| stream.unwrap().content.clone());
                let range = list(b"Range").filter(|r| r.len() >= 2 && r.len() % 2 == 0)?;
                let size: Vec<usize> = list(b"Size")?.iter().map(|&s| s.max(1.0) as usize).collect();
                if size.len() != domain.len() / 2 {
                    return None;
                }
                let encode = list(b"Encode").unwrap_or_else(|| size.iter().flat_map(|&s| [0.0, s as f64 - 1.0]).collect());
                let decode = list(b"Decode").unwrap_or_else(|| range.clone());
                let bits = get(doc, dict, b"BitsPerSample").and_then(number)? as u32;
                let outputs = range.len() / 2;
                let count = size.iter().try_fold(outputs, |all: usize, &s| all.checked_mul(s)).filter(|&n| n <= MOST_SAMPLES)?;
                let samples = unpack(&data, bits, count)?;
                Some(Self::Sampled { domain, range, size, encode, decode, samples })
            }
            2 => {
                let c0 = list(b"C0").unwrap_or_else(|| vec![0.0]);
                let c1 = list(b"C1").unwrap_or_else(|| vec![1.0]);
                let n = get(doc, dict, b"N").and_then(number)?;
                (c0.len() == c1.len()).then_some(Self::Exponential { domain, c0, c1, n })
            }
            3 => {
                let functions = get(doc, dict, b"Functions")?.as_array().ok()?;
                let functions = functions.iter().map(|f| Self::parse(doc, f)).collect::<Option<Vec<_>>>()?;
                let bounds = list(b"Bounds").unwrap_or_default();
                let encode = list(b"Encode")?;
                let fits = !functions.is_empty() && bounds.len() + 1 == functions.len() && encode.len() >= 2 * functions.len();
                fits.then_some(Self::Stitching { domain, functions, bounds, encode })
            }
            4 => {
                let data = stream?.decompressed_content().unwrap_or_else(|_| stream.unwrap().content.clone());
                let range = list(b"Range")?;
                let code = program(&data)?;
                Some(Self::Program { domain, range, code })
            }
            _ => None,
        }
    }

    pub fn eval(&self, input: &[f64]) -> Vec<f64> {
        let clip = |domain: &[f64], i: usize, v: f64| {
            let (low, high) = (domain[2 * i], domain[2 * i + 1]);
            if low <= high { v.clamp(low, high) } else { v.clamp(high, low) }
        };
        match self {
            Self::Each(all) => all.iter().flat_map(|f| f.eval(input)).collect(),
            Self::Exponential { domain, c0, c1, n } => {
                let x = clip(domain, 0, input.first().copied().unwrap_or(0.0));
                let x = if *n == 1.0 { x } else { x.max(0.0).powf(*n) };
                c0.iter().zip(c1).map(|(a, b)| a + x * (b - a)).collect()
            }
            Self::Stitching { domain, functions, bounds, encode } => {
                let x = clip(domain, 0, input.first().copied().unwrap_or(0.0));
                let k = bounds.iter().take_while(|&&b| x >= b).count().min(functions.len() - 1);
                let low = if k == 0 { domain[0] } else { bounds[k - 1] };
                let high = if k == bounds.len() { domain[1] } else { bounds[k] };
                let x = between(x, low, high, encode[2 * k], encode[2 * k + 1]);
                functions[k].eval(&[x])
            }
            Self::Sampled { domain, range, size, encode, decode, samples } => {
                let outputs = range.len() / 2;
                // Where it is in the table, along each input.
                let mut spots = Vec::with_capacity(size.len());
                for (i, &count) in size.iter().enumerate() {
                    let x = clip(domain, i, input.get(i).copied().unwrap_or(0.0));
                    let e = between(x, domain[2 * i], domain[2 * i + 1], encode[2 * i], encode[2 * i + 1]);
                    let e = e.clamp(0.0, (count - 1) as f64);
                    let low = (e.floor() as usize).min(count - 1);
                    spots.push((low, (low + 1).min(count - 1), e - low as f64));
                }
                let mut out = vec![0.0; outputs];
                // Every corner around it, weighed by how close it is.
                for corner in 0..1usize << spots.len() {
                    let (mut at, mut stride, mut weight) = (0, 1, 1.0);
                    for (i, &(low, high, part)) in spots.iter().enumerate() {
                        let up = corner >> i & 1 == 1;
                        weight *= if up { part } else { 1.0 - part };
                        at += stride * if up { high } else { low };
                        stride *= size[i];
                    }
                    if weight > 0.0 {
                        for (o, out) in out.iter_mut().enumerate() {
                            *out += weight * samples.get(at * outputs + o).copied().unwrap_or(0.0);
                        }
                    }
                }
                out.iter()
                    .enumerate()
                    .map(|(o, &v)| {
                        let v = decode[2 * o] + v * (decode[2 * o + 1] - decode[2 * o]);
                        clip(range, o, v)
                    })
                    .collect()
            }
            Self::Program { domain, range, code } => {
                let mut stack: Vec<f64> = input.iter().enumerate().map(|(i, &v)| clip(domain, i.min(domain.len() / 2 - 1), v)).collect();
                run(code, &mut stack);
                let outputs = range.len() / 2;
                let start = stack.len().saturating_sub(outputs);
                let mut out: Vec<f64> = stack[start..].to_vec();
                out.resize(outputs, 0.0);
                out.iter().enumerate().map(|(o, &v)| clip(range, o, v)).collect()
            }
        }
    }
}

/// Takes x from one span to another.
fn between(x: f64, from_low: f64, from_high: f64, to_low: f64, to_high: f64) -> f64 {
    if from_high == from_low { to_low } else { to_low + (x - from_low) * (to_high - to_low) / (from_high - from_low) }
}

/// Numbers of some bits each, between 0 and 1.
fn unpack(data: &[u8], bits: u32, count: usize) -> Option<Vec<f64>> {
    if !matches!(bits, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
        return None;
    }
    let most = ((1u64 << bits) - 1) as f64;
    let mut out = Vec::with_capacity(count);
    let mut reader = Bits::new(data);
    for _ in 0..count {
        out.push(reader.take(bits).unwrap_or(0) as f64 / most);
    }
    Some(out)
}

/// Reads a few bits at a time, the highest first.
pub struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub fn take(&mut self, bits: u32) -> Option<u64> {
        let mut value = 0u64;
        for _ in 0..bits {
            let byte = *self.data.get(self.at / 8)?;
            value = value << 1 | u64::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value)
    }

    /// Goes on at the start of the next byte.
    pub fn align(&mut self) {
        self.at = self.at.div_ceil(8) * 8;
    }

    pub fn is_done(&self) -> bool {
        self.at / 8 >= self.data.len()
    }
}

// ------------------------------------------------------------------ programs

#[derive(Debug, Clone)]
pub enum Op {
    Number(f64),
    Word(Word),
    /// Runs the first if true, otherwise the second.
    If(Vec<Op>, Option<Vec<Op>>),
}

#[derive(Debug, Clone, Copy)]
pub enum Word {
    Add, Sub, Mul, Div, Idiv, Mod, Neg, Abs, Ceiling, Floor, Round, Truncate, Sqrt, Sin, Cos, Atan, Exp, Ln, Log,
    Cvi, Cvr, Eq, Ne, Gt, Ge, Lt, Le, And, Or, Xor, Not, Bitshift, True, False, Copy, Dup, Exch, Index, Pop, Roll,
}

fn word(name: &str) -> Option<Word> {
    use Word::*;
    Some(match name {
        "add" => Add, "sub" => Sub, "mul" => Mul, "div" => Div, "idiv" => Idiv, "mod" => Mod, "neg" => Neg, "abs" => Abs,
        "ceiling" => Ceiling, "floor" => Floor, "round" => Round, "truncate" => Truncate, "sqrt" => Sqrt, "sin" => Sin,
        "cos" => Cos, "atan" => Atan, "exp" => Exp, "ln" => Ln, "log" => Log, "cvi" => Cvi, "cvr" => Cvr, "eq" => Eq,
        "ne" => Ne, "gt" => Gt, "ge" => Ge, "lt" => Lt, "le" => Le, "and" => And, "or" => Or, "xor" => Xor, "not" => Not,
        "bitshift" => Bitshift, "true" => True, "false" => False, "copy" => Copy, "dup" => Dup, "exch" => Exch,
        "index" => Index, "pop" => Pop, "roll" => Roll,
        _ => return None,
    })
}

fn program(data: &[u8]) -> Option<Vec<Op>> {
    let text = String::from_utf8_lossy(data);
    let spaced = text.replace('{', " { ").replace('}', " } ");
    let mut words = spaced.split_whitespace();
    if words.next()? != "{" {
        return None;
    }
    block(&mut words)
}

/// What is between braces, once the opening one is read.
fn block<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Vec<Op>> {
    let mut ops = Vec::new();
    // Blocks wait here for the if or ifelse after them.
    let mut waiting: Vec<Vec<Op>> = Vec::new();
    loop {
        match words.next()? {
            "}" => return Some(ops),
            "{" => waiting.push(block(words)?),
            "if" => ops.push(Op::If(waiting.pop()?, None)),
            "ifelse" => {
                let no = waiting.pop()?;
                ops.push(Op::If(waiting.pop()?, Some(no)));
            }
            text => match text.parse::<f64>() {
                Ok(value) => ops.push(Op::Number(value)),
                Err(_) => ops.push(Op::Word(word(text)?)),
            },
        }
    }
}

fn run(code: &[Op], stack: &mut Vec<f64>) {
    use Word::*;
    for op in code {
        if stack.len() > 1000 {
            return;
        }
        let word = match op {
            Op::Number(value) => {
                stack.push(*value);
                continue;
            }
            Op::If(yes, no) => {
                if stack.pop().unwrap_or(0.0) != 0.0 {
                    run(yes, stack);
                } else if let Some(no) = no {
                    run(no, stack);
                }
                continue;
            }
            Op::Word(word) => *word,
        };
        let mut pop = || stack.pop().unwrap_or(0.0);
        let truth = |yes: bool| if yes { 1.0 } else { 0.0 };
        let value = match word {
            Add | Sub | Mul | Div | Idiv | Mod | Atan | Exp | Eq | Ne | Gt | Ge | Lt | Le | And | Or | Xor | Bitshift => {
                let (b, a) = (pop(), pop());
                match word {
                    Add => a + b,
                    Sub => a - b,
                    Mul => a * b,
                    Div => if b == 0.0 { 0.0 } else { a / b },
                    Idiv => if b as i64 == 0 { 0.0 } else { (a as i64 / b as i64) as f64 },
                    Mod => if b as i64 == 0 { 0.0 } else { (a as i64 % b as i64) as f64 },
                    Atan => a.atan2(b).to_degrees().rem_euclid(360.0),
                    Exp => a.powf(b),
                    Eq => truth(a == b),
                    Ne => truth(a != b),
                    Gt => truth(a > b),
                    Ge => truth(a >= b),
                    Lt => truth(a < b),
                    Le => truth(a <= b),
                    // True is 1, so these work for both.
                    And => (a as i64 & b as i64) as f64,
                    Or => (a as i64 | b as i64) as f64,
                    Xor => (a as i64 ^ b as i64) as f64,
                    _ => if b >= 0.0 { ((a as i64) << (b as i64).min(63)) as f64 } else { ((a as i64) >> (-b as i64).min(63)) as f64 },
                }
            }
            Neg => -pop(),
            Abs => pop().abs(),
            Ceiling => pop().ceil(),
            Floor => pop().floor(),
            Round => (pop() + 0.5).floor(),
            Truncate | Cvi => pop().trunc(),
            Cvr => pop(),
            Sqrt => pop().max(0.0).sqrt(),
            Sin => pop().to_radians().sin(),
            Cos => pop().to_radians().cos(),
            Ln => pop().max(1e-300).ln(),
            Log => pop().max(1e-300).log10(),
            Not => {
                let a = pop();
                if a == 0.0 || a == 1.0 { truth(a == 0.0) } else { !(a as i64) as f64 }
            }
            True => 1.0,
            False => 0.0,
            Pop => {
                pop();
                continue;
            }
            Dup => {
                let a = stack.last().copied().unwrap_or(0.0);
                a
            }
            Exch => {
                let (b, a) = (pop(), pop());
                stack.push(b);
                a
            }
            Copy => {
                let n = (pop().max(0.0) as usize).min(stack.len());
                let start = stack.len() - n;
                stack.extend_from_within(start..);
                continue;
            }
            Index => {
                let n = pop().max(0.0) as usize;
                stack.len().checked_sub(n + 1).map_or(0.0, |at| stack[at])
            }
            Roll => {
                let (j, n) = (pop() as i64, pop().max(0.0) as usize);
                let n = n.min(stack.len());
                if n > 0 {
                    let start = stack.len() - n;
                    let j = j.rem_euclid(n as i64) as usize;
                    stack[start..].rotate_right(j);
                }
                continue;
            }
        };
        stack.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_work_out_their_values() {
        let code = program(b"{ dup 0.5 gt { 1 exch sub } if 2 mul 3 1 roll pop }").unwrap();
        let mut stack = vec![7.0, 9.0, 0.8];
        run(&code, &mut stack);
        assert_eq!(stack.len(), 2);
        assert!((stack[0] - 0.4).abs() < 1e-9 && stack[1] == 7.0, "{stack:?}");
        let code = program(b"{ 0 eq { 1 0 0 } { 0 1 0 } ifelse }").unwrap();
        let mut stack = vec![0.0];
        run(&code, &mut stack);
        assert_eq!(stack, [1.0, 0.0, 0.0]);
    }

    #[test]
    fn stitched_functions_take_the_right_part() {
        let part = |c0: f64, c1: f64| Function::Exponential { domain: vec![0.0, 1.0], c0: vec![c0], c1: vec![c1], n: 1.0 };
        let f = Function::Stitching {
            domain: vec![0.0, 1.0],
            functions: vec![part(0.0, 1.0), part(1.0, 0.0)],
            bounds: vec![0.5],
            encode: vec![0.0, 1.0, 0.0, 1.0],
        };
        assert!((f.eval(&[0.25])[0] - 0.5).abs() < 1e-9);
        assert!((f.eval(&[0.75])[0] - 0.5).abs() < 1e-9);
        assert!((f.eval(&[1.0])[0]).abs() < 1e-9);
        let table = Function::Sampled {
            domain: vec![0.0, 1.0],
            range: vec![0.0, 1.0],
            size: vec![3],
            encode: vec![0.0, 2.0],
            decode: vec![0.0, 1.0],
            samples: vec![0.0, 1.0, 0.0],
        };
        assert!((table.eval(&[0.25])[0] - 0.5).abs() < 1e-9);
        assert!((table.eval(&[0.5])[0] - 1.0).abs() < 1e-9);
    }
}
