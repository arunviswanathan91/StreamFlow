//! A small residual network (He et al. 2016, "Deep residual learning for image recognition") for per-event images:
//! a 3x3 stem, three stages of two basic blocks (widths w, 2w, 4w; the second and third stages halve the size),
//! global average pooling and one linear layer. Normalisation is by groups of channels, not by batch. The pooled vector is the image's embedding (for look-alikes).

use burn::module::Module;
use burn::nn::conv::{Conv2d, Conv2dConfig};
use burn::nn::pool::{AdaptiveAvgPool2d, AdaptiveAvgPool2dConfig};
use burn::nn::{GroupNorm, GroupNormConfig, Linear, LinearConfig, PaddingConfig2d};
use burn::tensor::activation::relu;
use burn::tensor::{Device, Tensor};

/// The shape of the network; saved with a model so it can be built again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetShape {
    pub channels: usize,
    pub classes: usize,
    /// Width of the first stage (default 16).
    pub width: usize,
    /// Basic blocks per stage (default 2).
    pub blocks: usize,
}

impl NetShape {
    pub fn embedding_len(&self) -> usize {
        4 * self.width
    }

    pub fn label(&self) -> String {
        format!("ResNet-{} (stage widths {}, {}, {}; {} blocks per stage)", 2 + 6 * self.blocks, self.width, 2 * self.width, 4 * self.width, self.blocks)
    }
}

#[derive(Module, Debug)]
pub struct Block {
    conv1: Conv2d,
    bn1: GroupNorm,
    conv2: Conv2d,
    bn2: GroupNorm,
    down: Option<Conv2d>,
    down_bn: Option<GroupNorm>,
}

/// Group normalisation (Wu and He 2018) in groups of 4 channels (or the next size that divides them evenly): the same in training and in use, and independent of
/// how images are batched, so a cell's class never depends on which other cells share its batch.
fn norm(c: usize, device: &Device) -> GroupNorm {
    let groups = (1..=(c / 4).max(1)).rev().find(|g| c % g == 0).unwrap_or(1);
    GroupNormConfig::new(groups, c).init(device)
}

fn conv3(cin: usize, cout: usize, stride: usize, device: &Device) -> Conv2d {
    Conv2dConfig::new([cin, cout], [3, 3]).with_stride([stride, stride]).with_padding(PaddingConfig2d::Explicit(1, 1, 1, 1)).with_bias(false).init(device)
}

impl Block {
    fn new(cin: usize, cout: usize, stride: usize, device: &Device) -> Block {
        let (down, down_bn) = if stride != 1 || cin != cout {
            (Some(Conv2dConfig::new([cin, cout], [1, 1]).with_stride([stride, stride]).with_bias(false).init(device)), Some(norm(cout, device)))
        } else {
            (None, None)
        };
        Block { conv1: conv3(cin, cout, stride, device), bn1: norm(cout, device), conv2: conv3(cout, cout, 1, device), bn2: norm(cout, device), down, down_bn }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let y = relu(self.bn1.forward(self.conv1.forward(x.clone())));
        let y = self.bn2.forward(self.conv2.forward(y));
        let skip = match (&self.down, &self.down_bn) {
            (Some(c), Some(b)) => b.forward(c.forward(x)),
            _ => x,
        };
        relu(y + skip)
    }
}

#[derive(Module, Debug)]
pub struct Net {
    stem: Conv2d,
    stem_bn: GroupNorm,
    blocks: Vec<Block>,
    pool: AdaptiveAvgPool2d,
    head: Linear,
}

impl Net {
    pub fn new(shape: &NetShape, device: &Device) -> Net {
        let w = shape.width;
        let mut blocks = Vec::new();
        let mut cin = w;
        for (stage, cout) in [w, 2 * w, 4 * w].into_iter().enumerate() {
            for b in 0..shape.blocks.max(1) {
                let stride = if stage > 0 && b == 0 { 2 } else { 1 };
                blocks.push(Block::new(cin, cout, stride, device));
                cin = cout;
            }
        }
        Net {
            stem: conv3(shape.channels, w, 1, device),
            stem_bn: norm(w, device),
            blocks,
            pool: AdaptiveAvgPool2dConfig::new([1, 1]).init(),
            head: LinearConfig::new(4 * w, shape.classes).init(device),
        }
    }

    /// The pooled embedding `[batch, 4w]`.
    pub fn embed(&self, x: Tensor<4>) -> Tensor<2> {
        let mut y = relu(self.stem_bn.forward(self.stem.forward(x)));
        for b in &self.blocks {
            y = b.forward(y);
        }
        let [n, c, _, _] = y.dims();
        self.pool.forward(y).reshape([n, c])
    }

    /// Class scores (logits) `[batch, classes]`.
    pub fn forward(&self, x: Tensor<4>) -> Tensor<2> {
        self.head.forward(self.embed(x))
    }
}
