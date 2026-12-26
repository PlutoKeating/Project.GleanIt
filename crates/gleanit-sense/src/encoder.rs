//! 一个只会往前算的 BERT 编码器。权重按行存成八位整数，装载时换回浮点数。

use std::collections::BTreeMap;

use ndarray::{Array1, Array2, ArrayViewMut1, Axis, Slice};
use serde::Deserialize;

use crate::words::Vocabulary;

const MAGIC: &[u8; 6] = b"GSNS1\n";

#[derive(Deserialize)]
struct Header {
    heads: usize,
    layers: usize,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    bias: f32,
    vocab: Vec<String>,
    tensors: Vec<Tensor>,
}

#[derive(Deserialize)]
struct Tensor {
    name: String,
    rows: usize,
    cols: usize,
    /// 八位整数：先是每行一个比例，再是全部整数。否则是浮点数。
    packed: bool,
    at: usize,
}

/// 词向量很大、每次只用几行：留在原来的八位整数里，用到哪行换哪行。
struct Table {
    cols: usize,
    scales: Vec<f32>,
    data: &'static [u8],
}

struct Linear {
    weight: Array2<f32>,
    bias: Array1<f32>,
}

struct Norm {
    gain: Array1<f32>,
    bias: Array1<f32>,
}

struct Layer {
    query: Linear,
    key: Linear,
    value: Linear,
    joined: Linear,
    joined_norm: Norm,
    wide: Linear,
    narrow: Linear,
    narrow_norm: Norm,
}

pub(crate) struct Encoder {
    pub vocabulary: Vocabulary,
    pub labels: Vec<String>,
    /// 认名字时，「不是名字」这一项要减去多少：宁可多抹一点。
    pub bias: f32,
    heads: usize,
    words: Table,
    places: Array2<f32>,
    kinds: Array2<f32>,
    norm: Norm,
    project: Option<Linear>,
    layers: Vec<Layer>,
    head: Option<Linear>,
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks()
        .0
        .iter()
        .map(|four| f32::from_le_bytes(*four))
        .collect()
}

struct Reader {
    tensors: BTreeMap<String, Tensor>,
    data: &'static [u8],
}

impl Reader {
    fn table(&self, name: &str) -> Option<Table> {
        let tensor = self.tensors.get(name)?;
        let body = tensor.at + tensor.rows * 4;
        Some(Table {
            cols: tensor.cols,
            scales: floats(self.data.get(tensor.at..body)?),
            data: self.data.get(body..body + tensor.rows * tensor.cols)?,
        })
    }

    fn matrix(&self, name: &str) -> Option<Array2<f32>> {
        let tensor = self.tensors.get(name)?;
        let (rows, cols) = (tensor.rows, tensor.cols);
        let data = if tensor.packed {
            let table = self.table(name)?;
            let mut data = vec![0.0; rows * cols];
            for (row, out) in data.chunks_exact_mut(cols).enumerate() {
                table.row(row, out);
            }
            data
        } else {
            floats(self.data.get(tensor.at..tensor.at + rows * cols * 4)?)
        };
        Array2::from_shape_vec((rows, cols), data).ok()
    }

    fn vector(&self, name: &str) -> Option<Array1<f32>> {
        self.matrix(name).map(|matrix| matrix.row(0).to_owned())
    }

    fn linear(&self, name: &str) -> Option<Linear> {
        Some(Linear {
            weight: self.matrix(&format!("{name}.weight"))?,
            bias: self.vector(&format!("{name}.bias"))?,
        })
    }

    fn norm(&self, name: &str) -> Option<Norm> {
        Some(Norm {
            gain: self.vector(&format!("{name}.weight"))?,
            bias: self.vector(&format!("{name}.bias"))?,
        })
    }
}

impl Table {
    #[allow(clippy::cast_possible_wrap)]
    fn row(&self, row: usize, out: &mut [f32]) {
        let scale = self.scales.get(row).copied().unwrap_or_default();
        let from = row * self.cols;
        if let Some(bytes) = self.data.get(from..from + self.cols) {
            for (value, byte) in out.iter_mut().zip(bytes) {
                *value = f32::from(*byte as i8) * scale;
            }
        }
    }
}

impl Linear {
    fn apply(&self, input: &Array2<f32>) -> Array2<f32> {
        input.dot(&self.weight.t()) + &self.bias
    }
}

impl Norm {
    #[allow(clippy::cast_precision_loss)]
    fn apply(&self, data: &mut Array2<f32>) {
        for mut line in data.rows_mut() {
            let width = line.len() as f32;
            let mean = line.sum() / width;
            let spread = line.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / width;
            let scale = 1.0 / (spread + 1e-12).sqrt();
            for ((value, gain), bias) in line.iter_mut().zip(&self.gain).zip(&self.bias) {
                *value = (*value - mean) * scale * gain + bias;
            }
        }
    }
}

/// 高斯误差线性单元；误差函数用 Abramowitz–Stegun 7.1.26，误差不到 2e-7。
fn gelu(x: f32) -> f32 {
    let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let tail = t
        * (0.254_829_6
            + t * (-0.284_496_74 + t * (1.421_413_7 + t * (-1.453_152 + t * 1.061_405_4))))
        * (-z * z).exp();
    let erf = (1.0 - tail).copysign(x);
    0.5 * x * (1.0 + erf)
}

fn softmax(mut line: ArrayViewMut1<'_, f32>) {
    let top = line.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    line.mapv_inplace(|value| (value - top).exp());
    let sum = line.sum();
    line.mapv_inplace(|value| value / sum);
}

impl Layer {
    #[allow(clippy::cast_precision_loss)]
    fn apply(&self, input: &Array2<f32>, heads: usize) -> Array2<f32> {
        let each = input.ncols() / heads;
        let scale = 1.0 / (each as f32).sqrt();
        let (query, key, value) = (
            self.query.apply(input),
            self.key.apply(input),
            self.value.apply(input),
        );
        let mut seen = Array2::zeros(input.raw_dim());
        for head in 0..heads {
            let part = Slice::from(head * each..(head + 1) * each);
            let mut weights = query
                .slice_axis(Axis(1), part)
                .dot(&key.slice_axis(Axis(1), part).t())
                * scale;
            weights.rows_mut().into_iter().for_each(softmax);
            seen.slice_axis_mut(Axis(1), part)
                .assign(&weights.dot(&value.slice_axis(Axis(1), part)));
        }
        let mut middle = self.joined.apply(&seen) + input;
        self.joined_norm.apply(&mut middle);
        let wide = self.wide.apply(&middle).mapv_into(gelu);
        let mut out = self.narrow.apply(&wide) + &middle;
        self.narrow_norm.apply(&mut out);
        out
    }
}

impl Encoder {
    /// 读模型文件。文件随程序一起编译进来，读不出来说明打包坏了。
    pub(crate) fn read(file: &'static [u8]) -> Option<Self> {
        let rest = file.strip_prefix(MAGIC.as_slice())?;
        let (length, rest) = rest.split_at_checked(4)?;
        let length = usize::try_from(u32::from_le_bytes(length.try_into().ok()?)).ok()?;
        let (header, data) = rest.split_at_checked(length)?;
        let header: Header = serde_json::from_slice(header).ok()?;
        let reader = Reader {
            tensors: header
                .tensors
                .into_iter()
                .map(|tensor| (tensor.name.clone(), tensor))
                .collect(),
            data,
        };
        let layers = (0..header.layers)
            .map(|index| {
                let linear = |name: &str| reader.linear(&format!("{index}.{name}"));
                let norm = |name: &str| reader.norm(&format!("{index}.{name}"));
                Some(Layer {
                    query: linear("query")?,
                    key: linear("key")?,
                    value: linear("value")?,
                    joined: linear("joined")?,
                    joined_norm: norm("joined_norm")?,
                    wide: linear("wide")?,
                    narrow: linear("narrow")?,
                    narrow_norm: norm("narrow_norm")?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            vocabulary: Vocabulary::new(header.vocab)?,
            labels: header.labels,
            bias: header.bias,
            heads: header.heads,
            words: reader.table("words")?,
            places: reader.matrix("places")?,
            kinds: reader.matrix("kinds")?,
            norm: reader.norm("norm")?,
            project: reader.linear("project"),
            layers,
            head: reader.linear("head"),
        })
    }

    /// 每个词片算出一行；有输出层的给出每个标签的分数。
    pub(crate) fn run(&self, ids: &[usize], kinds: &[usize]) -> Array2<f32> {
        let length = ids.len().min(self.places.nrows());
        let mut state = Array2::zeros((length, self.words.cols));
        for (at, mut line) in state.rows_mut().into_iter().enumerate() {
            if let Some(line) = line.as_slice_mut() {
                self.words.row(ids[at], line);
            }
            line += &self.places.row(at);
            line += &self.kinds.row(kinds[at]);
        }
        self.norm.apply(&mut state);
        if let Some(project) = &self.project {
            state = project.apply(&state);
        }
        for layer in &self.layers {
            state = layer.apply(&state, self.heads);
        }
        match &self.head {
            Some(head) => head.apply(&state),
            None => state,
        }
    }
}
