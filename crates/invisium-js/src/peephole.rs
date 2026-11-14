//! Superinstructions: a pass over a finished function's ops that writes a fused op at the start
//! of a few very common sequences. The original ops stay where they were, so every jump target
//! and every saved program counter keeps its meaning; the fused op's fast path skips over them,
//! and when the fast path does not apply it behaves exactly like the first op it replaced.

use crate::bytecode::*;

fn cmp_code(op: Op) -> Option<u8> {
    Some(match op {
        Op::Lt => CMP_LT,
        Op::Gt => CMP_GT,
        Op::Le => CMP_LE,
        Op::Ge => CMP_GE,
        Op::StrictEq => CMP_SEQ,
        Op::StrictNe => CMP_SNE,
        _ => return None,
    })
}

/// A Number binary operator the `*Bin` superinstructions handle.
pub fn is_num_bin(op: Op) -> bool {
    matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod | Op::Shl | Op::Shr | Op::UShr | Op::BitAnd | Op::BitOr | Op::BitXor)
}

/// The operators of `is_num_bin`, indexed by the code `BinSetLocal` carries.
pub const BIN_OPS: [Op; 11] = [Op::Add, Op::Sub, Op::Mul, Op::Div, Op::Mod, Op::Shl, Op::Shr, Op::UShr, Op::BitAnd, Op::BitOr, Op::BitXor];

fn bin_code(op: Op) -> Option<u8> {
    BIN_OPS.iter().position(|&b| b == op).map(|i| i as u8)
}

pub fn fuse(mut ops: Vec<Op>) -> Vec<Op> {
    let orig = ops.clone();
    let at = |i: usize| orig.get(i).copied();
    let bin = |i: usize| at(i).is_some_and(is_num_bin);
    for i in 0..orig.len() {
        let fused = match orig[i] {
            Op::Dup => match (at(i + 1), at(i + 2)) {
                (Some(Op::PutLocal(l)), Some(Op::Pop)) => Some(Op::SetLocalPop(l)),
                _ => None,
            },
            Op::GetLocal(l) => match (at(i + 1), at(i + 2), at(i + 3), at(i + 4), at(i + 5)) {
                (Some(Op::ToNumeric), Some(Op::Dup), Some(d @ (Op::Inc | Op::Dec)), Some(Op::PutLocal(l2)), Some(Op::Pop)) if l2 == l => {
                    Some(Op::IncLocalStmt(l, d == Op::Inc))
                }
                (Some(Op::GetLocal(b)), Some(c), Some(Op::JumpIfFalse(t)), _, _) if cmp_code(c).is_some() => {
                    cmp_code(c).map(|c| Op::LocLocCmpJump(c, l, b, t))
                }
                (Some(Op::Num(_)), Some(c), Some(Op::JumpIfFalse(t)), _, _) if cmp_code(c).is_some() => {
                    cmp_code(c).map(|c| Op::LocNumCmpJump(c, l, t))
                }
                (Some(Op::GetLocal(b)), _, _, _, _) if bin(i + 2) => Some(Op::LocLocBin(l, b)),
                (Some(Op::Num(_)), _, _, _, _) if bin(i + 2) => Some(Op::LocNumBin(l)),
                _ if bin(i + 1) => Some(Op::LocBin(l)),
                (Some(Op::GetProp(n)), _, _, _, _) => Some(Op::LocGetProp(l, n, false)),
                (Some(Op::GetPropKeep(n)), _, _, _, _) => Some(Op::LocGetProp(l, n, true)),
                (Some(Op::GetLocal(b)), Some(Op::GetElem), _, _, _) => Some(Op::LocLocElem(l, b)),
                _ => None,
            },
            Op::Num(k) if bin(i + 1) => Some(Op::NumBin(k)),
            Op::GetArg(a) => match at(i + 1) {
                Some(Op::InitLocal(l)) => Some(Op::ArgInit(l, a)),
                _ => None,
            },
            Op::LoadThis => match at(i + 1) {
                Some(Op::GetProp(n)) => Some(Op::ThisGetProp(n, false)),
                Some(Op::GetPropKeep(n)) => Some(Op::ThisGetProp(n, true)),
                _ => None,
            },
            op if is_num_bin(op) => match (at(i + 1), at(i + 2), at(i + 3), bin_code(op)) {
                (Some(Op::Dup), Some(Op::PutLocal(l)), Some(Op::Pop), Some(c)) => Some(Op::BinSetLocal(c, l)),
                _ => None,
            },
            op => match (cmp_code(op), at(i + 1)) {
                (Some(c), Some(Op::JumpIfFalse(t))) => Some(Op::CmpJumpFalse(c, t)),
                _ => None,
            },
        };
        if let Some(f) = fused {
            ops[i] = f;
        }
    }
    ops
}
