//! PDF functions (ISO 32000-1 7.10): sampled, exponential, stitching and PostScript calculator.
//!
//! Adapted from the functions of hayro-interpret 0.10.0 (Apache-2.0 OR MIT, see NOTICE). Changed:
//! it reads through the strict getters and the budgets of the page, refuses what is damaged and
//! every error of a calculator program, reads samples from their data as they are needed,
//! calculates in double precision, and compiles a program in one pass without recursion.

use super::image::is_space;
use super::*;
use pdf::Bytes;

/// The most inputs or outputs of a function, and components of a colour (ISO 32000-1 annex C).
pub(super) const MAX_VALUES: usize = 32;

/// How deep stitching functions nest.
const MAX_FUNCTION_DEPTH: usize = 16;

/// The most values on the stack of a calculator function (annex C).
const MAX_STACK: usize = 100;

/// The longest program of a calculator function, in bytes.
const MAX_PROGRAM_BYTES: i64 = 1 << 20;

/// Bytes past the last sample that are let through.
const TRAILING_BYTES: usize = 1 << 16;

type Interval = [f64; 2];

pub(super) struct Function {
    domain: Vec<Interval>,
    range: Option<Vec<Interval>>,
    outputs: usize,
    rule: Rule,
    _held: Held,
}

enum Rule {
    Sampled(Sampled),
    Exponential {
        c0: Vec<f64>,
        c1: Vec<f64>,
        power: f64,
    },
    Stitching {
        functions: Vec<Function>,
        bounds: Vec<f64>,
        encode: Vec<Interval>,
    },
    Calculator(Vec<Op>),
}

struct Sampled {
    /// One for each input.
    axes: Vec<Axis>,
    decode: Vec<Interval>,
    /// The bits of a sample.
    bits: usize,
    data: Bytes,
}

struct Axis {
    encode: Interval,
    size: usize,
    /// The samples from one place on the axis to the next.
    stride: usize,
}

impl Sampled {
    /// Sample `i`, which is in the data.
    fn get(&self, i: usize) -> f64 {
        let (start, end) = (i * self.bits, (i + 1) * self.bits);
        let bytes = self.data.get(start / 8..end.div_ceil(8)).unwrap_or(&[]);
        // At most 32 bits, on 5 bytes when they do not start on one.
        let v = bytes.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b));
        ((v >> (end.next_multiple_of(8) - end)) & self.max()) as f64
    }

    fn max(&self) -> u64 {
        (1 << self.bits) - 1
    }

    /// Interpolates between the samples around `x`.
    fn eval(
        &self,
        domain: &[Interval],
        x: &[f64],
        out: &mut [f64],
        meter: &mut Meter<'_>,
    ) -> Flow<()> {
        let mut first = 0;
        // The axes on which `x` is between two samples, and how far it is from the first.
        let mut between = [(0, 0.0); MAX_VALUES];
        let mut n = 0;
        for ((x, domain), axis) in x.iter().zip(domain).zip(&self.axes) {
            let last = axis.size - 1;
            let at = interpolate(*x, *domain, axis.encode);
            let at = at.max(0.0).min(last as f64);
            let part = at.fract();
            first += (at as usize).min(last) * axis.stride;
            if part > 0.0 {
                between[n] = (axis.stride, part);
                n += 1;
            }
        }
        let between = &between[..n];
        // No more than there are samples.
        let corners = 1usize << n;
        let work = corners.saturating_mul(n + out.len());
        meter.charge(i64::try_from(work).unwrap_or(i64::MAX))?;
        out.fill(0.0);
        for corner in 0..corners {
            let (mut at, mut weight) = (first, 1.0);
            for (i, (stride, part)) in between.iter().enumerate() {
                if (corner >> i) & 1 == 1 {
                    at += stride;
                    weight *= part;
                } else {
                    weight *= 1.0 - part;
                }
            }
            for (i, out) in out.iter_mut().enumerate() {
                *out += weight * self.get(at + i);
            }
        }
        let all = [0.0, self.max() as f64];
        for (out, decode) in out.iter_mut().zip(&self.decode) {
            *out = interpolate(*out, all, *decode);
        }
        Ok(())
    }
}

/// Where `x` of `from` is in `to`.
fn interpolate(x: f64, from: Interval, to: Interval) -> f64 {
    if from[0] == from[1] {
        return to[0];
    }
    to[0] + (x - from[0]) * (to[1] - to[0]) / (from[1] - from[0])
}

impl Function {
    pub(super) fn inputs(&self) -> usize {
        self.domain.len()
    }

    pub(super) fn outputs(&self) -> usize {
        self.outputs
    }

    /// The values for `input`: one is read for each input and written for each output.
    pub(super) fn eval(&self, input: &[f64], out: &mut [f64], meter: &mut Meter<'_>) -> Flow<()> {
        meter.charge(self.outputs as i64)?;
        let mut x = [0.0; MAX_VALUES];
        for ((x, v), domain) in x.iter_mut().zip(input).zip(&self.domain) {
            *x = v.max(domain[0]).min(domain[1]);
        }
        let x = &x[..self.domain.len()];
        match &self.rule {
            Rule::Sampled(s) => s.eval(&self.domain, x, out, meter)?,
            Rule::Exponential { c0, c1, power } => {
                let part = x[0].powf(*power);
                for (out, (c0, c1)) in out.iter_mut().zip(c0.iter().zip(c1)) {
                    *out = c0 + part * (c1 - c0);
                }
            }
            Rule::Stitching {
                functions,
                bounds,
                encode,
            } => {
                let (x, [lo, hi]) = (x[0], self.domain[0]);
                // The first part is one point when it ends where the domain starts.
                let i = if x == lo && bounds.first() == Some(&lo) {
                    0
                } else {
                    bounds.partition_point(|b| *b <= x)
                };
                let from = if i == 0 { lo } else { bounds[i - 1] };
                let to = bounds.get(i).copied().unwrap_or(hi);
                let x = interpolate(x, [from, to], encode[i]);
                functions[i].eval(&[x], out, meter)?;
            }
            Rule::Calculator(code) => run(code, x, out, meter)?,
        }
        // A power of 0 or of a negative number that does not exist, or an overflow.
        if !out.iter().all(|v| v.is_finite()) {
            return refuse("function");
        }
        if let Some(range) = &self.range {
            for (out, range) in out.iter_mut().zip(range) {
                *out = out.max(range[0]).min(range[1]);
            }
        }
        Ok(())
    }
}

impl Raster<'_> {
    /// The function that `o` is or refers to.
    pub(super) fn function(&mut self, o: &Object) -> Flow<Function> {
        self.nested_function(o, MAX_FUNCTION_DEPTH)
    }

    fn nested_function(&mut self, o: &Object, depth: usize) -> Flow<Function> {
        let Some(depth) = depth.checked_sub(1) else {
            return refuse("function");
        };
        let (mut o, _copy) = self.resolve(o)?;
        let dict = match &o {
            Object::Dict(d) => d,
            Object::Stream(sd) => &sd.dict,
            _ => return refuse("function"),
        };
        let mut held = self.mem.hold();
        let kind = self.d.strict_int(dict, b"FunctionType")?;
        let domain = self.intervals(dict, b"Domain", &mut held)?;
        let domain = domain.unwrap_or_default();
        let range = self.intervals(dict, b"Range", &mut held)?;
        let ordered = |v: &[Interval]| v.iter().all(|[lo, hi]| lo <= hi);
        if !(1..=MAX_VALUES).contains(&domain.len())
            || !ordered(&domain)
            || !range.as_deref().is_none_or(ordered)
        {
            return refuse("function");
        }

        let one = domain.len() == 1;
        let (rule, outputs) = match (kind, &range) {
            (Some(0), Some(range)) => {
                let (mut sampled, size) = self.sampled(dict, domain.len(), range, &mut held)?;
                // A predictor puts a byte before each row.
                let cap = size.saturating_mul(2).saturating_add(TRAILING_BYTES);
                sampled.data = self.function_data(&mut o, cap as i64)?;
                if sampled.data.len() < size {
                    return refuse("function");
                }
                (Rule::Sampled(sampled), range.len())
            }
            (Some(2), _) if one => {
                let c0 = self.list(dict, b"C0", &mut held)?;
                let c1 = self.list(dict, b"C1", &mut held)?;
                let c0 = c0.unwrap_or_else(|| vec![0.0]);
                let c1 = c1.unwrap_or_else(|| vec![1.0]);
                let power = self.d.strict_number(dict, b"N")?;
                let (Some(power), outputs) = (power, c0.len()) else {
                    return refuse("function");
                };
                if c1.len() != outputs {
                    return refuse("function");
                }
                (Rule::Exponential { c0, c1, power }, outputs)
            }
            (Some(3), _) if one => self.stitching(dict, domain[0], depth, &mut held)?,
            (Some(4), Some(range)) => {
                let program = self.function_data(&mut o, MAX_PROGRAM_BYTES)?;
                let code = compile(&program, &self.mem, &mut held)?;
                (Rule::Calculator(code), range.len())
            }
            _ => return refuse("function"),
        };
        let whole = range.as_ref().is_none_or(|r| r.len() == outputs);
        if !(1..=MAX_VALUES).contains(&outputs) || !whole {
            return refuse("function");
        }
        Ok(Function {
            domain,
            range,
            outputs,
            rule,
            _held: held,
        })
    }

    /// A sampled function without its data, and the bytes that the samples take.
    fn sampled(
        &mut self,
        dict: &Dict,
        inputs: usize,
        range: &[Interval],
        held: &mut Held,
    ) -> Flow<(Sampled, usize)> {
        let sizes = self.list(dict, b"Size", held)?.unwrap_or_default();
        let encode = self.intervals(dict, b"Encode", held)?;
        let decode = self.intervals(dict, b"Decode", held)?;
        let decode = decode.unwrap_or_else(|| range.to_vec());
        let bits = self.d.strict_int(dict, b"BitsPerSample")?;
        let bits = match bits {
            Some(bits @ (1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)) => bits as usize,
            _ => return refuse("function"),
        };
        // Cubic interpolation is a hint: like most readers this one is always linear.
        if !matches!(self.d.strict_int(dict, b"Order")?, None | Some(1 | 3)) {
            return refuse("function");
        }
        let encoded = encode.as_ref().is_none_or(|e| e.len() == inputs);
        if sizes.len() != inputs || !encoded || decode.len() != range.len() {
            return refuse("function");
        }

        let mut axes = Vec::new();
        held.grow_by((inputs * size_of::<Axis>()) as u64)?;
        axes.try_reserve_exact(inputs)?;
        let mut stride = range.len();
        for (i, size) in sizes.iter().enumerate() {
            if !(1.0..=f64::from(u32::MAX)).contains(size) || size.fract() != 0.0 {
                return refuse("function");
            }
            axes.push(Axis {
                encode: encode.as_ref().map_or([0.0, size - 1.0], |e| e[i]),
                size: *size as usize,
                stride,
            });
            let Some(next) = stride.checked_mul(*size as usize) else {
                return refuse("function");
            };
            stride = next;
        }
        let Some(size) = stride.checked_mul(bits).map(|b| b.div_ceil(8)) else {
            return refuse("function");
        };
        let sampled = Sampled {
            axes,
            decode,
            bits,
            data: Bytes::new(Vec::new(), 0, None),
        };
        Ok((sampled, size))
    }

    /// A stitching function on `domain`, and its number of outputs.
    fn stitching(
        &mut self,
        dict: &Dict,
        domain: Interval,
        depth: usize,
        held: &mut Held,
    ) -> Flow<(Rule, usize)> {
        let Some((Object::Array(parts), _copy)) = self.entry(dict, b"Functions")? else {
            return refuse("function");
        };
        let bounds = self.list(dict, b"Bounds", held)?.unwrap_or_default();
        let encode = self.intervals(dict, b"Encode", held)?;
        let encode = encode.unwrap_or_default();
        let [lo, hi] = domain;
        if bounds.len() + 1 != parts.len()
            || encode.len() != parts.len()
            || !bounds.is_sorted()
            || !bounds.iter().all(|b| (lo..=hi).contains(b))
        {
            return refuse("function");
        }
        let mut functions: Vec<Function> = Vec::new();
        held.grow_by((parts.len() * size_of::<Function>()) as u64)?;
        functions.try_reserve_exact(parts.len())?;
        for part in &parts {
            functions.push(self.nested_function(part, depth)?);
        }
        let outputs = functions.first().map_or(0, Function::outputs);
        let fits = |f: &Function| f.inputs() == 1 && f.outputs() == outputs;
        if !functions.iter().all(fits) {
            return refuse("function");
        }
        let rule = Rule::Stitching {
            functions,
            bounds,
            encode,
        };
        Ok((rule, outputs))
    }

    /// The data of the stream `o`, of at most `cap` bytes.
    fn function_data(&mut self, o: &mut Object, cap: i64) -> Flow<Bytes> {
        let Object::Stream(sd) = o else {
            return refuse("function");
        };
        match self.data(sd, cap, "function")? {
            (data, None) => Ok(data),
            _ => refuse("function"),
        }
    }

    /// The array of numbers `dict[key]`, if there is one, charged to `held`.
    pub(super) fn list(
        &mut self,
        dict: &Dict,
        key: &[u8],
        held: &mut Held,
    ) -> Flow<Option<Vec<f64>>> {
        let Some((array, _copy)) = self.entry(dict, key)? else {
            return Ok(None);
        };
        let Object::Array(array) = array else {
            return refuse("object");
        };
        let mut out = Vec::new();
        held.grow_by((array.len() * size_of::<f64>()) as u64)?;
        out.try_reserve_exact(array.len())?;
        for o in &array {
            out.push(self.number(o)?);
        }
        Ok(Some(out))
    }

    /// As [`Raster::list`], in pairs.
    fn intervals(
        &mut self,
        dict: &Dict,
        key: &[u8],
        held: &mut Held,
    ) -> Flow<Option<Vec<Interval>>> {
        let Some(list) = self.list(dict, key, held)? else {
            return Ok(None);
        };
        let (pairs, rest) = list.as_chunks::<2>();
        if !rest.is_empty() {
            return refuse("function");
        }
        held.grow_by((list.len() * size_of::<f64>()) as u64)?;
        Ok(Some(pairs.to_vec()))
    }
}

/// An operator of a calculator function (ISO 32000-1 table 42).
#[derive(Clone, Copy)]
enum Op {
    Push(Value),
    One(fn(f64) -> f64),
    Two(fn(f64, f64) -> f64),
    Integers(fn(i32, i32) -> Option<i32>),
    Compare(fn(&f64, &f64) -> bool),
    /// `eq`, or `ne` when false.
    Equal(bool),
    Logic(fn(i32, i32) -> i32, fn(bool, bool) -> bool),
    Not,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
    /// Goes on at another place, which is further on.
    Jump(usize),
    /// Takes a boolean, and goes on at another place when it is false.
    Unless(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Value {
    Number(f64),
    Truth(bool),
}

/// The tokens of a program: braces, and what is between them, white space and comments.
fn tokens(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = data;
    std::iter::from_fn(move || {
        loop {
            let start = rest.iter().position(|b| !is_space(b))?;
            rest = &rest[start..];
            if rest[0] != b'%' {
                break;
            }
            let end = rest.iter().position(|b| matches!(b, b'\n' | b'\r'));
            rest = &rest[end.unwrap_or(rest.len())..];
        }
        let ends = |b: &u8| is_space(b) || matches!(b, b'{' | b'}' | b'%');
        let end = match rest[0] {
            b'{' | b'}' => 1,
            _ => rest.iter().position(ends).unwrap_or(rest.len()),
        };
        let (token, after) = rest.split_at(end);
        rest = after;
        Some(token)
    })
}

/// The program `data`, charged to `held`.
fn compile(data: &[u8], mem: &Mem, held: &mut Held) -> Flow<Vec<Op>> {
    let count = tokens(data).count();
    held.grow_by((count * size_of::<Op>()) as u64)?;
    let mut code = Vec::new();
    code.try_reserve_exact(count)?;
    let _nesting = mem.charge((count * 3 * size_of::<usize>()) as u64)?;
    // The braces that are open: where each block starts, and how many of `blocks` are outside it.
    let mut open: Vec<(usize, usize)> = Vec::new();
    open.try_reserve_exact(count)?;
    // Where the blocks start that wait for their `if` or `ifelse`.
    let mut blocks: Vec<usize> = Vec::new();
    blocks.try_reserve_exact(count)?;
    for token in tokens(data) {
        // One pair of braces is around all of it.
        if open.is_empty() && (token != b"{" || !code.is_empty()) {
            return refuse("function");
        }
        let waiting = blocks.len() - open.last().map_or(0, |(_, outside)| *outside);
        match token {
            b"{" if waiting < 2 => {
                open.push((code.len(), blocks.len()));
                // Its operator puts the jump past the block here.
                code.push(Op::Jump(0));
            }
            b"}" if waiting == 0 => blocks.extend(open.pop().map(|(start, _)| start)),
            b"if" if waiting == 1 => {
                let end = code.len();
                if let Some(start) = blocks.pop() {
                    code[start] = Op::Unless(end);
                }
            }
            b"ifelse" if waiting == 2 => {
                let end = code.len();
                if let (Some(second), Some(first)) = (blocks.pop(), blocks.pop()) {
                    // The first block runs into the jump at the start of the second.
                    code[first] = Op::Unless(second + 1);
                    code[second] = Op::Jump(end);
                }
            }
            _ if waiting == 0 => match operator(token) {
                Some(op) => code.push(op),
                None => return refuse("function"),
            },
            _ => return refuse("function"),
        }
    }
    match code.first_mut() {
        Some(start) if open.is_empty() => *start = Op::Jump(1),
        _ => return refuse("function"),
    }
    Ok(code)
}

fn operator(token: &[u8]) -> Option<Op> {
    if token.iter().all(|b| b"0123456789+-.eE".contains(b)) {
        let v: f64 = std::str::from_utf8(token).ok()?.parse().ok()?;
        return v.is_finite().then_some(Op::Push(Value::Number(v)));
    }
    Some(match token {
        b"true" => Op::Push(Value::Truth(true)),
        b"false" => Op::Push(Value::Truth(false)),
        b"abs" => Op::One(f64::abs),
        b"ceiling" => Op::One(f64::ceil),
        b"cos" => Op::One(|v| v.to_radians().cos()),
        b"cvi" | b"truncate" => Op::One(f64::trunc),
        b"cvr" => Op::One(|v| v),
        b"floor" => Op::One(f64::floor),
        b"ln" => Op::One(f64::ln),
        b"log" => Op::One(f64::log10),
        b"neg" => Op::One(|v| -v),
        // Halves go up.
        b"round" => Op::One(|v| (v + 0.5).floor()),
        b"sin" => Op::One(|v| v.to_radians().sin()),
        b"sqrt" => Op::One(f64::sqrt),
        b"add" => Op::Two(|a, b| a + b),
        // From 0 to 360 degrees.
        b"atan" => Op::Two(|a, b| {
            let degrees = a.atan2(b).to_degrees();
            if degrees < 0.0 {
                degrees + 360.0
            } else {
                degrees
            }
        }),
        b"div" => Op::Two(|a, b| a / b),
        b"exp" => Op::Two(f64::powf),
        b"mod" => Op::Two(|a, b| a % b),
        b"mul" => Op::Two(|a, b| a * b),
        b"sub" => Op::Two(|a, b| a - b),
        b"idiv" => Op::Integers(i32::checked_div),
        // To the right when negative; 0 comes in.
        b"bitshift" => Op::Integers(|v, by| {
            let (v, n) = (v as u32, by.unsigned_abs());
            let v = if by < 0 {
                v.checked_shr(n)
            } else {
                v.checked_shl(n)
            };
            Some(v.unwrap_or(0) as i32)
        }),
        b"ge" => Op::Compare(f64::ge),
        b"gt" => Op::Compare(f64::gt),
        b"le" => Op::Compare(f64::le),
        b"lt" => Op::Compare(f64::lt),
        b"eq" => Op::Equal(true),
        b"ne" => Op::Equal(false),
        b"and" => Op::Logic(|a, b| a & b, |a, b| a && b),
        b"or" => Op::Logic(|a, b| a | b, |a, b| a || b),
        b"xor" => Op::Logic(|a, b| a ^ b, |a, b| a != b),
        b"not" => Op::Not,
        b"copy" => Op::Copy,
        b"dup" => Op::Dup,
        b"exch" => Op::Exch,
        b"index" => Op::Index,
        b"pop" => Op::Pop,
        b"roll" => Op::Roll,
        _ => return None,
    })
}

struct Stack {
    values: [Value; MAX_STACK],
    len: usize,
}

impl Stack {
    fn push(&mut self, v: Value) -> Flow<()> {
        // A division by zero, a logarithm of zero and the like are errors.
        let exists = !matches!(v, Value::Number(n) if !n.is_finite());
        match self.values.get_mut(self.len) {
            Some(slot) if exists => *slot = v,
            _ => return refuse("function"),
        }
        self.len += 1;
        Ok(())
    }

    /// The `n` values on top.
    fn top(&mut self, n: usize) -> Flow<&mut [Value]> {
        match self.len.checked_sub(n) {
            Some(start) => Ok(&mut self.values[start..self.len]),
            None => refuse("function"),
        }
    }

    fn pop(&mut self) -> Flow<Value> {
        let v = self.top(1)?[0];
        self.len -= 1;
        Ok(v)
    }

    fn number(&mut self) -> Flow<f64> {
        match self.pop()? {
            Value::Number(v) => Ok(v),
            Value::Truth(_) => refuse("function"),
        }
    }

    fn integer(&mut self) -> Flow<i32> {
        integer(self.number()?)
    }

    /// A number of values on the stack.
    fn count(&mut self) -> Flow<usize> {
        match usize::try_from(self.integer()?) {
            Ok(n) if n <= MAX_STACK => Ok(n),
            _ => refuse("function"),
        }
    }
}

fn integer(v: f64) -> Flow<i32> {
    if v.fract() == 0.0 && v >= f64::from(i32::MIN) && v <= f64::from(i32::MAX) {
        Ok(v as i32)
    } else {
        refuse("function")
    }
}

/// Runs `code` on `input`. What is on top of the stack in the end is `out`.
fn run(code: &[Op], input: &[f64], out: &mut [f64], meter: &mut Meter<'_>) -> Flow<()> {
    // No operator goes back, so each runs once at most.
    meter.charge(code.len() as i64)?;
    let mut stack = Stack {
        values: [Value::Number(0.0); MAX_STACK],
        len: 0,
    };
    for v in input {
        stack.push(Value::Number(*v))?;
    }
    let mut at = 0;
    while let Some(op) = code.get(at) {
        at += 1;
        match *op {
            Op::Push(v) => stack.push(v)?,
            Op::One(f) => {
                let v = stack.number()?;
                stack.push(Value::Number(f(v)))?;
            }
            Op::Two(f) => {
                let (b, a) = (stack.number()?, stack.number()?);
                stack.push(Value::Number(f(a, b)))?;
            }
            Op::Integers(f) => {
                let (b, a) = (stack.integer()?, stack.integer()?);
                let Some(v) = f(a, b) else {
                    return refuse("function");
                };
                stack.push(Value::Number(f64::from(v)))?;
            }
            Op::Compare(f) => {
                let (b, a) = (stack.number()?, stack.number()?);
                stack.push(Value::Truth(f(&a, &b)))?;
            }
            Op::Equal(want) => {
                let (b, a) = (stack.pop()?, stack.pop()?);
                stack.push(Value::Truth((a == b) == want))?;
            }
            Op::Logic(integers, truths) => {
                let v = match (stack.pop()?, stack.pop()?) {
                    (Value::Truth(b), Value::Truth(a)) => Value::Truth(truths(a, b)),
                    (Value::Number(b), Value::Number(a)) => {
                        let v = integers(integer(a)?, integer(b)?);
                        Value::Number(f64::from(v))
                    }
                    _ => return refuse("function"),
                };
                stack.push(v)?;
            }
            Op::Not => {
                let v = match stack.pop()? {
                    Value::Truth(v) => Value::Truth(!v),
                    Value::Number(v) => Value::Number(f64::from(!integer(v)?)),
                };
                stack.push(v)?;
            }
            Op::Copy => {
                let n = stack.count()?;
                meter.charge(n as i64)?;
                stack.top(n)?;
                let len = stack.len;
                if len + n > MAX_STACK {
                    return refuse("function");
                }
                stack.values.copy_within(len - n..len, len);
                stack.len += n;
            }
            Op::Dup => {
                let v = stack.top(1)?[0];
                stack.push(v)?;
            }
            Op::Exch => stack.top(2)?.swap(0, 1),
            Op::Index => {
                let n = stack.count()?;
                let v = stack.top(n + 1)?[0];
                stack.push(v)?;
            }
            Op::Pop => {
                stack.pop()?;
            }
            Op::Roll => {
                let (by, n) = (stack.integer()?, stack.count()?);
                meter.charge(n as i64)?;
                let values = stack.top(n)?;
                if n > 0 {
                    values.rotate_right(by.rem_euclid(n as i32) as usize);
                }
            }
            Op::Jump(to) => at = to,
            Op::Unless(to) => match stack.pop()? {
                Value::Truth(true) => {}
                Value::Truth(false) => at = to,
                Value::Number(_) => return refuse("function"),
            },
        }
    }
    let results = stack.top(out.len())?;
    for (out, v) in out.iter_mut().zip(results) {
        match v {
            Value::Number(v) => *out = *v,
            Value::Truth(_) => return refuse("function"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
