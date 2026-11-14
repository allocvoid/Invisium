//! WebGL commands as plain, sendable data. `gl::Cmd` cannot cross threads only because a
//! draw's uniforms are an `Rc<[u8]>` (draws whose uniforms did not change share one, and the
//! device may compare them by pointer); `WireCmd` is the same command with the uniforms as
//! bytes, or "the same as the previous draw's" so the sharing survives the trip.

use invisium::draw::gl::{
    Attachment, BlockBind, BufferId, ClearColor, Cmd, ConstAttr, Draw, DrawState, IndexSource, ProgramDesc, ProgramId, Rect4, Target, TexBind, TexDesc,
    TextureId, VertexAttr,
};
use std::rc::Rc;

pub struct WireDraw {
    pub target: Target,
    pub state: DrawState,
    pub program: ProgramId,
    pub attrs: Vec<VertexAttr>,
    pub consts: Vec<ConstAttr>,
    pub index: Option<IndexSource>,
    pub first: u32,
    pub count: u32,
    pub instances: u32,
    /// `None`: the same uniforms as the previous draw in the stream.
    pub uniforms: Option<Vec<u8>>,
    pub blocks: Vec<BlockBind>,
    pub textures: Vec<TexBind>,
}

pub enum WireCmd {
    Configure { width: u32, height: u32, alpha: bool, depth: bool, stencil: bool, samples: u32, premultiplied: bool, preserve: bool },
    Present,
    BufferCreate { id: BufferId, index: bool, bytes: Vec<u8> },
    BufferWrite { id: BufferId, offset: u32, bytes: Vec<u8> },
    BufferCopy { src: BufferId, src_offset: u32, dst: BufferId, dst_offset: u32, size: u32 },
    BufferDelete { id: BufferId },
    TextureCreate { id: TextureId, desc: TexDesc },
    TextureGrow { id: TextureId, mips: u32 },
    TextureWrite { id: TextureId, level: u32, layer: u32, x: u32, y: u32, width: u32, height: u32, depth: u32, bytes: Vec<u8> },
    GenerateMips { id: TextureId },
    CopyToTexture { src: Target, src_color: u32, src_x: u32, src_y: u32, dst: Attachment, dst_x: u32, dst_y: u32, width: u32, height: u32 },
    TextureDelete { id: TextureId },
    ProgramCreate { id: ProgramId, desc: Box<ProgramDesc> },
    ProgramDelete { id: ProgramId },
    Clear { target: Target, colors: Vec<(u32, ClearColor)>, depth: Option<f32>, stencil: Option<u32>, color_mask: [bool; 4], stencil_mask: u32, scissor: Option<Rect4> },
    Draw(Box<WireDraw>),
    Blit { src: Target, src_color: u32, src_rect: Rect4, dst: Target, dst_rect: Rect4, color: bool, depth: bool, stencil: bool, linear: bool },
}

/// One end of a command stream: remembers the last draw's uniforms.
#[derive(Default)]
pub struct Uniforms(Option<Rc<[u8]>>);

impl Uniforms {
    /// The page's side: a command made sendable.
    pub fn to_wire(&mut self, c: Cmd) -> WireCmd {
        match c {
            Cmd::Configure { width, height, alpha, depth, stencil, samples, premultiplied, preserve } => {
                WireCmd::Configure { width, height, alpha, depth, stencil, samples, premultiplied, preserve }
            }
            Cmd::Present => WireCmd::Present,
            Cmd::BufferCreate { id, index, bytes } => WireCmd::BufferCreate { id, index, bytes },
            Cmd::BufferWrite { id, offset, bytes } => WireCmd::BufferWrite { id, offset, bytes },
            Cmd::BufferCopy { src, src_offset, dst, dst_offset, size } => WireCmd::BufferCopy { src, src_offset, dst, dst_offset, size },
            Cmd::BufferDelete { id } => WireCmd::BufferDelete { id },
            Cmd::TextureCreate { id, desc } => WireCmd::TextureCreate { id, desc },
            Cmd::TextureGrow { id, mips } => WireCmd::TextureGrow { id, mips },
            Cmd::TextureWrite { id, level, layer, x, y, width, height, depth, bytes } => WireCmd::TextureWrite { id, level, layer, x, y, width, height, depth, bytes },
            Cmd::GenerateMips { id } => WireCmd::GenerateMips { id },
            Cmd::CopyToTexture { src, src_color, src_x, src_y, dst, dst_x, dst_y, width, height } => {
                WireCmd::CopyToTexture { src, src_color, src_x, src_y, dst, dst_x, dst_y, width, height }
            }
            Cmd::TextureDelete { id } => WireCmd::TextureDelete { id },
            Cmd::ProgramCreate { id, desc } => WireCmd::ProgramCreate { id, desc },
            Cmd::ProgramDelete { id } => WireCmd::ProgramDelete { id },
            Cmd::Clear { target, colors, depth, stencil, color_mask, stencil_mask, scissor } => WireCmd::Clear { target, colors, depth, stencil, color_mask, stencil_mask, scissor },
            Cmd::Draw(d) => {
                let d = *d;
                let same = self.0.as_ref().is_some_and(|u| Rc::ptr_eq(u, &d.uniforms));
                let uniforms = if same { None } else { Some(d.uniforms.to_vec()) };
                self.0 = Some(d.uniforms);
                WireCmd::Draw(Box::new(WireDraw {
                    target: d.target,
                    state: d.state,
                    program: d.program,
                    attrs: d.attrs,
                    consts: d.consts,
                    index: d.index,
                    first: d.first,
                    count: d.count,
                    instances: d.instances,
                    uniforms,
                    blocks: d.blocks,
                    textures: d.textures,
                }))
            }
            Cmd::Blit { src, src_color, src_rect, dst, dst_rect, color, depth, stencil, linear } => WireCmd::Blit { src, src_color, src_rect, dst, dst_rect, color, depth, stencil, linear },
        }
    }

    /// The device's side: the command again (draws with unchanged uniforms share them again).
    pub fn from_wire(&mut self, w: WireCmd) -> Cmd {
        match w {
            WireCmd::Configure { width, height, alpha, depth, stencil, samples, premultiplied, preserve } => {
                Cmd::Configure { width, height, alpha, depth, stencil, samples, premultiplied, preserve }
            }
            WireCmd::Present => Cmd::Present,
            WireCmd::BufferCreate { id, index, bytes } => Cmd::BufferCreate { id, index, bytes },
            WireCmd::BufferWrite { id, offset, bytes } => Cmd::BufferWrite { id, offset, bytes },
            WireCmd::BufferCopy { src, src_offset, dst, dst_offset, size } => Cmd::BufferCopy { src, src_offset, dst, dst_offset, size },
            WireCmd::BufferDelete { id } => Cmd::BufferDelete { id },
            WireCmd::TextureCreate { id, desc } => Cmd::TextureCreate { id, desc },
            WireCmd::TextureGrow { id, mips } => Cmd::TextureGrow { id, mips },
            WireCmd::TextureWrite { id, level, layer, x, y, width, height, depth, bytes } => Cmd::TextureWrite { id, level, layer, x, y, width, height, depth, bytes },
            WireCmd::GenerateMips { id } => Cmd::GenerateMips { id },
            WireCmd::CopyToTexture { src, src_color, src_x, src_y, dst, dst_x, dst_y, width, height } => {
                Cmd::CopyToTexture { src, src_color, src_x, src_y, dst, dst_x, dst_y, width, height }
            }
            WireCmd::TextureDelete { id } => Cmd::TextureDelete { id },
            WireCmd::ProgramCreate { id, desc } => Cmd::ProgramCreate { id, desc },
            WireCmd::ProgramDelete { id } => Cmd::ProgramDelete { id },
            WireCmd::Clear { target, colors, depth, stencil, color_mask, stencil_mask, scissor } => Cmd::Clear { target, colors, depth, stencil, color_mask, stencil_mask, scissor },
            WireCmd::Draw(d) => {
                let d = *d;
                let uniforms: Rc<[u8]> = match (d.uniforms, &self.0) {
                    (Some(bytes), _) => Rc::from(bytes),
                    (None, Some(last)) => last.clone(),
                    // (a stream never starts with "the same as before"; a hostile one gets none)
                    (None, None) => Rc::from(&[][..]),
                };
                self.0 = Some(uniforms.clone());
                Cmd::Draw(Box::new(Draw {
                    target: d.target,
                    state: d.state,
                    program: d.program,
                    attrs: d.attrs,
                    consts: d.consts,
                    index: d.index,
                    first: d.first,
                    count: d.count,
                    instances: d.instances,
                    uniforms,
                    blocks: d.blocks,
                    textures: d.textures,
                }))
            }
            WireCmd::Blit { src, src_color, src_rect, dst, dst_rect, color, depth, stencil, linear } => Cmd::Blit { src, src_color, src_rect, dst, dst_rect, color, depth, stencil, linear },
        }
    }
}

const _: fn() = || {
    fn send<T: Send>() {}
    send::<WireCmd>();
};
