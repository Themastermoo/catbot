// SPDX-License-Identifier: Apache-2.0
//! Piper's model, VITS, written in Rust for Candle by Catbot (voice stage R3a), after the
//! VITS paper and code (Kim et al. 2021, github.com/jaywalnut310/vits, MIT) that Piper trains
//! (github.com/rhasspy/piper, MIT). Only speaking is here (no training parts), for one speaker
//! and one sentence at a time, so nothing is padded and no masks are needed.
//!
//! Phoneme numbers → the text encoder (a transformer with relative positions) → the duration
//! predictor (a stochastic one: noise run backwards through its flows, with a rational-quadratic
//! spline) says how long each phoneme lasts → each phoneme's mean and spread repeated that long,
//! with noise → the flow, backwards → the decoder (HiFi-GAN) makes the samples.
//!
//! Sizes come from the weights, and each conv's dilation and padding from the voice file, so
//! Piper's low, medium and high voices all load.

use std::collections::HashMap;

use candle_core::{D, DType, Device, Tensor};

use super::onnx::{ConvSpec, Voice};

type R<T> = Result<T, String>;

fn e(err: candle_core::Error) -> String {
    err.to_string()
}

/// The weights, as tensors, taken out by name.
struct Store {
    weights: HashMap<String, (Vec<usize>, Vec<f32>)>,
    convs: HashMap<String, ConvSpec>,
    device: Device,
}

impl Store {
    fn has(&self, name: &str) -> bool {
        self.weights.contains_key(name)
    }

    fn get(&self, name: &str) -> R<Tensor> {
        let (dims, data) = self.weights.get(name).ok_or_else(|| format!("the voice has no {name}"))?;
        Tensor::from_slice(data, dims.as_slice(), &self.device).map_err(e)
    }

    fn data(&self, name: &str) -> R<Vec<f32>> {
        self.weights.get(name).map(|w| w.1.clone()).ok_or_else(|| format!("the voice has no {name}"))
    }

    /// A conv layer: `{layer}.weight`, `{layer}.bias` if there is one, and its settings.
    fn conv(&self, layer: &str, transpose: bool) -> R<Conv> {
        let name = format!("{layer}.weight");
        let w = self.get(&name)?;
        let b = if self.has(&format!("{layer}.bias")) { Some(self.get(&format!("{layer}.bias"))?.reshape(((), 1)).map_err(e)?) } else { None };
        let spec = self.convs.get(&name).copied().unwrap_or(ConvSpec { dilation: 1, padding: 0, stride: 1, groups: 1 });
        Ok(Conv { w, b, spec, transpose })
    }

    fn norm(&self, layer: &str) -> R<Norm> {
        Ok(Norm { gamma: self.get(&format!("{layer}.gamma"))?, beta: self.get(&format!("{layer}.beta"))? })
    }

    /// How many of `{prefix}{i}{suffix}` there are, from 0 up.
    fn count(&self, prefix: &str, suffix: &str) -> usize {
        (0..).take_while(|i| self.has(&format!("{prefix}{i}{suffix}"))).count()
    }
}

/// A 1D convolution (or a transposed one), on [1, channels, time].
struct Conv {
    w: Tensor,
    b: Option<Tensor>,
    spec: ConvSpec,
    transpose: bool,
}

impl Conv {
    fn forward(&self, x: &Tensor) -> R<Tensor> {
        let s = self.spec;
        let y = if self.transpose { x.conv_transpose1d(&self.w, s.padding, 0, s.stride, s.dilation, s.groups) } else { x.conv1d(&self.w, s.padding, s.stride, s.dilation, s.groups) }.map_err(e)?;
        match &self.b {
            Some(b) => y.broadcast_add(b).map_err(e),
            None => Ok(y),
        }
    }
}

/// Layer norm over the channels of [1, channels, time].
struct Norm {
    gamma: Tensor,
    beta: Tensor,
}

impl Norm {
    fn forward(&self, x: &Tensor) -> R<Tensor> {
        let x = x.transpose(1, 2).map_err(e)?;
        let mean = x.mean_keepdim(D::Minus1).map_err(e)?;
        let centred = x.broadcast_sub(&mean).map_err(e)?;
        let var = centred.sqr().map_err(e)?.mean_keepdim(D::Minus1).map_err(e)?;
        let normed = centred.broadcast_div(&(var + 1e-5).map_err(e)?.sqrt().map_err(e)?).map_err(e)?;
        normed.broadcast_mul(&self.gamma).and_then(|x| x.broadcast_add(&self.beta)).and_then(|x| x.transpose(1, 2)).map_err(e)
    }
}

/// Self-attention with relative positions (VITS's MultiHeadAttention, a window each way).
struct Attention {
    q: Conv,
    k: Conv,
    v: Conv,
    o: Conv,
    rel_k: Tensor,
    rel_v: Tensor,
    heads: usize,
    window: usize,
}

impl Attention {
    fn forward(&self, x: &Tensor) -> R<Tensor> {
        let (_, channels, t) = x.dims3().map_err(e)?;
        let kc = channels / self.heads;
        let split = |c: &Conv| -> R<Tensor> { c.forward(x)?.reshape((self.heads, kc, t)).and_then(|y| y.transpose(1, 2)).and_then(|y| y.contiguous()).map_err(e) };
        let q = (split(&self.q)? / (kc as f64).sqrt()).map_err(e)?;
        let (k, v) = (split(&self.k)?, split(&self.v)?);
        let mut scores = q.matmul(&k.t().map_err(e)?).map_err(e)?;
        // Relative keys: query i, key j, offset j − i within the window.
        let span = 2 * self.window + 1;
        let rq = q.broadcast_matmul(&self.rel_k.t().map_err(e)?).map_err(e)?; // [heads, t, span]
        let rq = Tensor::cat(&[&rq, &Tensor::zeros((self.heads, t, 1), DType::F32, x.device()).map_err(e)?], 2).map_err(e)?;
        let mut to_abs = Vec::with_capacity(t * t);
        for i in 0..t {
            for j in 0..t {
                let off = j as i64 - i as i64;
                to_abs.push(if off.unsigned_abs() as usize <= self.window { (off + self.window as i64) as u32 } else { span as u32 });
            }
        }
        let to_abs = Tensor::from_vec(to_abs, (1, t, t), x.device()).and_then(|i| i.broadcast_as((self.heads, t, t))).and_then(|i| i.contiguous()).map_err(e)?;
        scores = (scores + rq.gather(&to_abs, 2).map_err(e)?).map_err(e)?;
        let p = candle_nn::ops::softmax_last_dim(&scores).map_err(e)?;
        let mut out = p.matmul(&v).map_err(e)?;
        // Relative values: each offset's weight, then its embedding.
        let (mut to_rel, mut valid) = (Vec::with_capacity(t * span), Vec::with_capacity(t * span));
        for i in 0..t {
            for o in 0..span {
                let j = i as i64 + o as i64 - self.window as i64;
                let inside = (0..t as i64).contains(&j);
                to_rel.push(if inside { j as u32 } else { 0 });
                valid.push(if inside { 1f32 } else { 0.0 });
            }
        }
        let to_rel = Tensor::from_vec(to_rel, (1, t, span), x.device()).and_then(|i| i.broadcast_as((self.heads, t, span))).and_then(|i| i.contiguous()).map_err(e)?;
        let valid = Tensor::from_vec(valid, (1, t, span), x.device()).map_err(e)?;
        let rw = p.gather(&to_rel, 2).and_then(|w| w.broadcast_mul(&valid)).map_err(e)?;
        out = (out + rw.broadcast_matmul(&self.rel_v).map_err(e)?).map_err(e)?;
        let out = out.transpose(1, 2).and_then(|o| o.contiguous()).and_then(|o| o.reshape((1, channels, t))).map_err(e)?;
        self.o.forward(&out)
    }
}

/// The text encoder: phoneme table, transformer layers, and the mean and spread of each phoneme.
struct TextEncoder {
    emb: Tensor,
    layers: Vec<(Attention, Norm, Conv, Conv, Norm)>,
    proj: Conv,
}

impl TextEncoder {
    /// (the hidden state, means, log spreads), each [1, channels, phonemes].
    fn forward(&self, ids: &[u32]) -> R<(Tensor, Tensor, Tensor)> {
        let (_, hidden) = self.emb.dims2().map_err(e)?;
        let ids = Tensor::new(ids, self.emb.device()).map_err(e)?;
        let mut x = (self.emb.index_select(&ids, 0).map_err(e)? * (hidden as f64).sqrt()).map_err(e)?;
        x = x.t().and_then(|x| x.unsqueeze(0)).and_then(|x| x.contiguous()).map_err(e)?;
        for (attn, norm1, ffn1, ffn2, norm2) in &self.layers {
            x = norm1.forward(&(&x + attn.forward(&x)?).map_err(e)?)?;
            let y = ffn2.forward(&same_pad(&ffn1.forward(&same_pad(&x, &ffn1.w)?)?.relu().map_err(e)?, &ffn2.w)?)?;
            x = norm2.forward(&(&x + y).map_err(e)?)?;
        }
        let stats = self.proj.forward(&x)?;
        let half = stats.dim(1).map_err(e)? / 2;
        Ok((x, stats.narrow(1, 0, half).map_err(e)?, stats.narrow(1, half, half).map_err(e)?))
    }
}

/// Pads the time axis for a conv with no padding of its own, so its output keeps the length
/// (the encoder's FFN pads before each conv: (k − 1) / 2 before, k / 2 after).
fn same_pad(x: &Tensor, w: &Tensor) -> R<Tensor> {
    let k = w.dim(2).map_err(e)?;
    x.pad_with_zeros(2, (k - 1) / 2, k / 2).map_err(e)
}

/// Dilated depth-separable convolutions (VITS's DDSConv), with GELU.
struct DdsConv {
    layers: Vec<(Conv, Norm, Conv, Norm)>,
}

impl DdsConv {
    fn load(s: &Store, layer: &str) -> R<Self> {
        let n = s.count(&format!("{layer}.convs_sep."), ".weight");
        let layers = (0..n)
            .map(|i| Ok((s.conv(&format!("{layer}.convs_sep.{i}"), false)?, s.norm(&format!("{layer}.norms_1.{i}"))?, s.conv(&format!("{layer}.convs_1x1.{i}"), false)?, s.norm(&format!("{layer}.norms_2.{i}"))?)))
            .collect::<R<_>>()?;
        Ok(DdsConv { layers })
    }

    fn forward(&self, x: &Tensor, g: Option<&Tensor>) -> R<Tensor> {
        let mut x = match g {
            Some(g) => (x + g).map_err(e)?,
            None => x.clone(),
        };
        for (sep, n1, one, n2) in &self.layers {
            let y = n1.forward(&sep.forward(&x)?)?.gelu_erf().map_err(e)?;
            let y = n2.forward(&one.forward(&y)?)?.gelu_erf().map_err(e)?;
            x = (x + y).map_err(e)?;
        }
        Ok(x)
    }
}

/// One of the duration predictor's spline flows (VITS's ConvFlow), run backwards.
struct ConvFlow {
    pre: Conv,
    convs: DdsConv,
    proj: Conv,
    filter: usize,
}

/// The stochastic duration predictor (speaking only).
struct Durations {
    pre: Conv,
    convs: DdsConv,
    proj: Conv,
    /// Its flows, in the order they run backwards (the last first).
    flows: Vec<ConvFlow>,
    /// The first flow (an elementwise affine), run backwards: (x − m) × scale, per channel.
    m: [f32; 2],
    scale: [f32; 2],
}

const BINS: usize = 10;
const TAIL: f32 = 5.0;

impl Durations {
    /// Each phoneme's log duration, from the encoder's hidden state and noise.
    fn forward(&self, x: &Tensor, noise_w: f32, rng: &mut Noise) -> R<Vec<f32>> {
        let g = self.proj.forward(&self.convs.forward(&self.pre.forward(x)?, None)?)?;
        let t = x.dim(2).map_err(e)?;
        let mut z0: Vec<f32> = (0..t).map(|_| rng.normal() * noise_w).collect();
        let mut z1: Vec<f32> = (0..t).map(|_| rng.normal() * noise_w).collect();
        for flow in &self.flows {
            std::mem::swap(&mut z0, &mut z1); // Flip
            let x0 = Tensor::from_slice(&z0, (1, 1, t), x.device()).map_err(e)?;
            let h = flow.proj.forward(&flow.convs.forward(&flow.pre.forward(&x0)?, Some(&g))?)?;
            let h: Vec<Vec<f32>> = h.squeeze(0).and_then(|h| h.to_vec2()).map_err(e)?; // [3·bins − 1][t]
            let root = (flow.filter as f32).sqrt();
            for (ti, z) in z1.iter_mut().enumerate() {
                let column: Vec<f32> = h.iter().map(|row| row[ti]).collect();
                let widths: Vec<f32> = column[..BINS].iter().map(|v| v / root).collect();
                let heights: Vec<f32> = column[BINS..2 * BINS].iter().map(|v| v / root).collect();
                *z = spline_inverse(*z, &widths, &heights, &column[2 * BINS..]);
            }
        }
        std::mem::swap(&mut z0, &mut z1); // the last Flip
        Ok(z0.iter().map(|z| (z - self.m[0]) * self.scale[0]).collect())
    }
}

/// A rational-quadratic spline, inverted, with linear tails beyond ±5 (Durkan et al. 2019, as
/// nflows and VITS write it).
fn spline_inverse(y: f32, widths: &[f32], heights: &[f32], derivatives: &[f32]) -> f32 {
    if !(-TAIL..=TAIL).contains(&y) {
        return y;
    }
    const MIN_BIN: f32 = 1e-3;
    const MIN_DERIVATIVE: f32 = 1e-3;
    let n = widths.len();
    let softmax = |v: &[f32]| -> Vec<f32> {
        let most = v.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let ex: Vec<f32> = v.iter().map(|x| (x - most).exp()).collect();
        let sum: f32 = ex.iter().sum();
        ex.iter().map(|x| MIN_BIN + (1.0 - MIN_BIN * n as f32) * x / sum).collect()
    };
    let edges = |sizes: Vec<f32>| -> Vec<f32> {
        let mut out = vec![-TAIL];
        let mut sum = 0.0;
        for s in &sizes {
            sum += s;
            out.push(2.0 * TAIL * sum - TAIL);
        }
        out[n] = TAIL;
        out
    };
    let cw = edges(softmax(widths));
    let ch = edges(softmax(heights));
    // The ends' slopes are 1, the linear tails'.
    let end = (1.0f32 - MIN_DERIVATIVE).exp_m1().ln();
    let softplus = |x: f32| if x > 20.0 { x } else { x.exp().ln_1p() };
    let d: Vec<f32> = std::iter::once(end).chain(derivatives.iter().copied()).chain(std::iter::once(end)).map(|x| MIN_DERIVATIVE + softplus(x)).collect();
    let mut bin = 0;
    for (i, edge) in ch.iter().enumerate().take(n) {
        if y >= *edge {
            bin = i;
        }
    }
    let (x0, w) = (cw[bin], cw[bin + 1] - cw[bin]);
    let (y0, h) = (ch[bin], ch[bin + 1] - ch[bin]);
    let delta = h / w;
    let (d0, d1) = (d[bin], d[bin + 1]);
    let dy = y - y0;
    let a = dy * (d0 + d1 - 2.0 * delta) + h * (delta - d0);
    let b = h * d0 - dy * (d0 + d1 - 2.0 * delta);
    let c = -delta * dy;
    let disc = (b * b - 4.0 * a * c).max(0.0);
    let root = (2.0 * c) / (-b - disc.sqrt());
    root * w + x0
}

/// One of the flow's coupling layers (VITS's ResidualCouplingLayer, mean only), run backwards.
struct Coupling {
    pre: Conv,
    in_layers: Vec<Conv>,
    res_skip: Vec<Conv>,
    post: Conv,
}

impl Coupling {
    fn backward(&self, x: &Tensor) -> R<Tensor> {
        let half = x.dim(1).map_err(e)? / 2;
        let x0 = x.narrow(1, 0, half).map_err(e)?;
        let x1 = x.narrow(1, half, half).map_err(e)?;
        // WaveNet: gated layers, with skips summed.
        let mut h = self.pre.forward(&x0)?;
        let hidden = h.dim(1).map_err(e)?;
        let mut out: Option<Tensor> = None;
        let last = self.in_layers.len() - 1;
        for (i, (inl, rs)) in self.in_layers.iter().zip(&self.res_skip).enumerate() {
            let a = inl.forward(&h)?;
            let acts = (a.narrow(1, 0, hidden).and_then(|t| t.tanh()).map_err(e)? * candle_nn::ops::sigmoid(&a.narrow(1, hidden, hidden).map_err(e)?).map_err(e)?).map_err(e)?;
            let r = rs.forward(&acts)?;
            let skip = if i < last {
                h = (h + r.narrow(1, 0, hidden).map_err(e)?).map_err(e)?;
                r.narrow(1, hidden, hidden).map_err(e)?
            } else {
                r
            };
            out = Some(match out {
                Some(o) => (o + skip).map_err(e)?,
                None => skip,
            });
        }
        let m = self.post.forward(&out.ok_or("a coupling layer with no layers")?)?;
        Tensor::cat(&[&x0, &(x1 - m).map_err(e)?], 1).map_err(e)
    }
}

/// A residual block: its convs, each with a second conv if it's a ResBlock1.
type Block = Vec<(Conv, Option<Conv>)>;

/// The decoder (HiFi-GAN's generator).
struct Decoder {
    pre: Conv,
    ups: Vec<Conv>,
    /// Per upsampling, its residual blocks.
    blocks: Vec<Vec<Block>>,
    post: Conv,
}

impl Decoder {
    fn forward(&self, z: &Tensor) -> R<Tensor> {
        let mut x = self.pre.forward(z)?;
        for (up, blocks) in self.ups.iter().zip(&self.blocks) {
            x = up.forward(&candle_nn::ops::leaky_relu(&x, 0.1).map_err(e)?)?;
            let mut sum: Option<Tensor> = None;
            for block in blocks {
                let mut y = x.clone();
                for (c1, c2) in block {
                    let mut t = c1.forward(&candle_nn::ops::leaky_relu(&y, 0.1).map_err(e)?)?;
                    if let Some(c2) = c2 {
                        t = c2.forward(&candle_nn::ops::leaky_relu(&t, 0.1).map_err(e)?)?;
                    }
                    y = (y + t).map_err(e)?;
                }
                sum = Some(match sum {
                    Some(s) => (s + y).map_err(e)?,
                    None => y,
                });
            }
            x = (sum.ok_or("an upsampling with no blocks")? / blocks.len() as f64).map_err(e)?;
        }
        // PyTorch's own leaky slope here (0.01), as VITS has it.
        self.post.forward(&candle_nn::ops::leaky_relu(&x, 0.01).map_err(e)?)?.tanh().map_err(e)
    }
}

/// Piper's model, loaded.
pub struct Vits {
    enc: TextEncoder,
    dp: Durations,
    flow: Vec<Coupling>,
    dec: Decoder,
}

/// How a line is spoken: Piper's own defaults are 0.667, 1 and 0.8.
#[derive(Clone, Copy, Debug)]
pub struct Scales {
    pub noise: f32,
    /// Larger is slower.
    pub length: f32,
    pub noise_w: f32,
}

impl Default for Scales {
    fn default() -> Self {
        Scales { noise: 0.667, length: 1.0, noise_w: 0.8 }
    }
}

impl Vits {
    pub fn load(voice: Voice) -> R<Self> {
        let s = Store { weights: voice.weights.into_iter().map(|(k, w)| (k, (w.dims, w.data))).collect(), convs: voice.convs, device: Device::Cpu };
        let n_layers = s.count("enc_p.encoder.attn_layers.", ".conv_q.weight");
        if n_layers == 0 {
            return Err("this isn't a Piper voice (no text encoder in it)".into());
        }
        let mut layers = Vec::new();
        for i in 0..n_layers {
            let a = format!("enc_p.encoder.attn_layers.{i}");
            let rel = s.get(&format!("{a}.emb_rel_k"))?; // [1, 2·window + 1, k channels]
            let (_, span, kc) = rel.dims3().map_err(e)?;
            let channels = s.get(&format!("{a}.conv_q.weight"))?.dim(0).map_err(e)?;
            let attn = Attention {
                q: s.conv(&format!("{a}.conv_q"), false)?,
                k: s.conv(&format!("{a}.conv_k"), false)?,
                v: s.conv(&format!("{a}.conv_v"), false)?,
                o: s.conv(&format!("{a}.conv_o"), false)?,
                rel_k: rel.squeeze(0).map_err(e)?,
                rel_v: s.get(&format!("{a}.emb_rel_v"))?.squeeze(0).map_err(e)?,
                heads: channels / kc,
                window: (span - 1) / 2,
            };
            let f = format!("enc_p.encoder.ffn_layers.{i}");
            layers.push((attn, s.norm(&format!("enc_p.encoder.norm_layers_1.{i}"))?, s.conv(&format!("{f}.conv_1"), false)?, s.conv(&format!("{f}.conv_2"), false)?, s.norm(&format!("enc_p.encoder.norm_layers_2.{i}"))?));
        }
        let enc = TextEncoder { emb: s.get("enc_p.emb.weight")?, layers, proj: s.conv("enc_p.proj", false)? };

        // The duration predictor's spline flows that speaking uses, last first.
        let mut cf: Vec<usize> = (1..16).filter(|i| s.has(&format!("dp.flows.{i}.pre.weight"))).collect();
        cf.reverse();
        let flows = cf
            .iter()
            .map(|i| {
                let l = format!("dp.flows.{i}");
                Ok(ConvFlow { pre: s.conv(&format!("{l}.pre"), false)?, convs: DdsConv::load(&s, &format!("{l}.convs"))?, proj: s.conv(&format!("{l}.proj"), false)?, filter: s.get(&format!("{l}.pre.weight"))?.dim(0).map_err(e)? })
            })
            .collect::<R<_>>()?;
        let m = s.data("dp.flows.0.m")?;
        // Exported already as exp(−logs), the multiplier speaking uses.
        let scale = match s.data("/dp/flows.0/Exp_output_0") {
            Ok(v) => v,
            Err(_) => s.data("dp.flows.0.logs")?.iter().map(|l| (-l).exp()).collect(),
        };
        if m.len() != 2 || scale.len() != 2 {
            return Err("the duration predictor's first flow isn't two channels".into());
        }
        let dp = Durations { pre: s.conv("dp.pre", false)?, convs: DdsConv::load(&s, "dp.convs")?, proj: s.conv("dp.proj", false)?, flows, m: [m[0], m[1]], scale: [scale[0], scale[1]] };

        let mut flow = Vec::new();
        for i in (0..16).filter(|i| s.has(&format!("flow.flows.{i}.pre.weight"))).rev() {
            let l = format!("flow.flows.{i}");
            let n = s.count(&format!("{l}.enc.in_layers."), ".weight");
            flow.push(Coupling {
                pre: s.conv(&format!("{l}.pre"), false)?,
                in_layers: (0..n).map(|j| s.conv(&format!("{l}.enc.in_layers.{j}"), false)).collect::<R<_>>()?,
                res_skip: (0..n).map(|j| s.conv(&format!("{l}.enc.res_skip_layers.{j}"), false)).collect::<R<_>>()?,
                post: s.conv(&format!("{l}.post"), false)?,
            });
        }

        let n_ups = s.count("dec.ups.", ".weight");
        let n_blocks = (0..).take_while(|j| s.has(&format!("dec.resblocks.{j}.convs.0.weight")) || s.has(&format!("dec.resblocks.{j}.convs1.0.weight"))).count();
        if n_ups == 0 || n_blocks % n_ups != 0 {
            return Err("the decoder's layers don't fit together".into());
        }
        let per = n_blocks / n_ups;
        let mut blocks = Vec::new();
        for i in 0..n_ups {
            let mut stage = Vec::new();
            for j in i * per..(i + 1) * per {
                let r = format!("dec.resblocks.{j}");
                let block = if s.has(&format!("{r}.convs1.0.weight")) {
                    (0..s.count(&format!("{r}.convs1."), ".weight")).map(|k| Ok((s.conv(&format!("{r}.convs1.{k}"), false)?, Some(s.conv(&format!("{r}.convs2.{k}"), false)?)))).collect::<R<Vec<_>>>()?
                } else {
                    (0..s.count(&format!("{r}.convs."), ".weight")).map(|k| Ok((s.conv(&format!("{r}.convs.{k}"), false)?, None))).collect::<R<Vec<_>>>()?
                };
                stage.push(block);
            }
            blocks.push(stage);
        }
        let dec = Decoder { pre: s.conv("dec.conv_pre", false)?, ups: (0..n_ups).map(|i| s.conv(&format!("dec.ups.{i}"), true)).collect::<R<_>>()?, blocks, post: s.conv("dec.conv_post", false)? };
        Ok(Vits { enc, dp, flow, dec })
    }

    /// Samples for one sentence's phoneme numbers (the voice's own rate).
    pub fn speak(&self, ids: &[u32], scales: Scales, rng: &mut Noise) -> R<Vec<f32>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let (x, m, logs) = self.enc.forward(ids)?;
        let logw = self.dp.forward(&x, scales.noise_w, rng)?;
        let frames: Vec<u32> = logw.iter().map(|l| (l.exp() * scales.length).ceil().max(0.0) as u32).collect();
        let total: u32 = frames.iter().sum();
        if total == 0 {
            return Ok(Vec::new());
        }
        // Each phoneme's mean and spread, held for its frames.
        let index: Vec<u32> = frames.iter().enumerate().flat_map(|(i, n)| std::iter::repeat_n(i as u32, *n as usize)).collect();
        let index = Tensor::new(index.as_slice(), x.device()).map_err(e)?;
        let m = m.index_select(&index, 2).map_err(e)?;
        let logs = logs.index_select(&index, 2).map_err(e)?;
        let (c, t) = (m.dim(1).map_err(e)?, m.dim(2).map_err(e)?);
        let noise: Vec<f32> = (0..c * t).map(|_| rng.normal() * scales.noise).collect();
        let noise = Tensor::from_vec(noise, (1, c, t), x.device()).map_err(e)?;
        let mut z = (m + (logs.exp().map_err(e)? * noise).map_err(e)?).map_err(e)?;
        for coupling in &self.flow {
            z = z.flip(&[1]).map_err(e)?;
            z = coupling.backward(&z)?;
        }
        let audio = self.dec.forward(&z)?;
        audio.flatten_all().and_then(|a| a.to_vec1()).map_err(e)
    }
}

/// Normal noise, the same every time for the same line (xorshift and Box–Muller).
pub struct Noise(u64, Option<f32>);

impl Noise {
    pub fn new(seed: u64) -> Self {
        Noise(seed.max(1), None)
    }

    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    pub fn normal(&mut self) -> f32 {
        if let Some(v) = self.1.take() {
            return v;
        }
        let (u, v) = (self.uniform(), self.uniform());
        let r = (-2.0 * u.ln()).sqrt();
        let a = 2.0 * std::f32::consts::PI * v;
        self.1 = Some(r * a.sin());
        r * a.cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spline_with_even_bins_and_unit_slopes_leaves_a_value_alone() {
        // Equal widths and heights and slopes of 1 everywhere make the spline the identity.
        let flat = vec![0.0; BINS];
        let ones = vec![(1.0f32 - 1e-3).exp_m1().ln(); BINS - 1];
        for y in [-4.9f32, -1.0, 0.0, 0.3, 2.5, 4.99] {
            assert!((spline_inverse(y, &flat, &flat, &ones) - y).abs() < 1e-4, "{y}");
        }
        assert_eq!(spline_inverse(7.0, &flat, &flat, &ones), 7.0, "outside ±5 it's linear");
    }

    #[test]
    fn noise_is_normal_and_the_same_each_time() {
        let mut a = Noise::new(7);
        let v: Vec<f32> = (0..20_000).map(|_| a.normal()).collect();
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / v.len() as f32;
        assert!(mean.abs() < 0.03 && (var - 1.0).abs() < 0.05, "{mean} {var}");
        let mut b = Noise::new(7);
        assert_eq!(v[..5], (0..5).map(|_| b.normal()).collect::<Vec<_>>()[..]);
    }
}
