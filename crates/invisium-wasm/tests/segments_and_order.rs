//! Element, data count and data sections; section order and sizes; LEB128; custom sections.

mod builder;
use builder::*;
use invisium_wasm::*;
use ErrorKind::{Invalid, Malformed, Unsupported};

fn ok(b: &[u8]) -> Module {
    decode(b, &Limits::default()).unwrap_or_else(|e| panic!("expected a valid module: {e}"))
}
fn kind(b: &[u8]) -> ErrorKind {
    match decode(b, &Limits::default()) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.kind,
    }
}

/// Two functions, a funcref table and an externref table, plus the given element segments.
fn with_elems(elems: &[Vec<u8>]) -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &[END]).func(t, &[], &[END]);
    m.table(FUNCREF, 4, None).table(EXTERNREF, 4, None);
    for e in elems {
        m.elem(e);
    }
    m.build()
}

#[test]
fn element_segments_all_eight_encodings() {
    let off = expr(&i32_const(0));
    let cat = |parts: &[&[u8]]| parts.concat();
    let forms = vec![
        cat(&[&[0], &off, &[2, 0, 1]]),                         // 0: active table 0, func indices
        cat(&[&[1, 0x00], &[1, 1]]),                            // 1: passive, elemkind
        cat(&[&[2, 0], &off, &[0x00, 1, 0]]),                   // 2: active explicit table
        cat(&[&[3, 0x00], &[1, 0]]),                            // 3: declarative
        cat(&[&[4], &off, &[2, 0xD2, 0, END, 0xD0, FUNCREF, END]]), // 4: active, exprs
        cat(&[&[5, FUNCREF], &[1, 0xD2, 1, END]]),              // 5: passive exprs
        cat(&[&[6, 1], &off, &[EXTERNREF, 1, 0xD0, EXTERNREF, END]]), // 6: table 1, externref
        cat(&[&[7, FUNCREF], &[1, 0xD2, 0, END]]),              // 7: declarative exprs
    ];
    let module = ok(&with_elems(&forms));
    let e = module.elem_segments();
    assert_eq!(e.len(), 8);
    assert_eq!(e[0].items, ElemItems::Funcs(vec![0, 1]));
    assert_eq!(e[5].items, ElemItems::Exprs(vec![ConstExpr::RefFunc(1)]));
    assert_eq!(e[1].mode, ElemMode::Passive);
    assert_eq!(e[3].mode, ElemMode::Declarative);
    assert_eq!(e[6].elem_type, ValType::ExternRef);
    assert!(matches!(e[6].mode, ElemMode::Active { table: 1, .. }));

    assert_eq!(kind(&with_elems(&[vec![8, 0x00, 0]])), Malformed);
    assert_eq!(kind(&with_elems(&[cat(&[&[1, 0x01], &[0]])])), Malformed); // elemkind
    assert_eq!(kind(&with_elems(&[cat(&[&[2, 1], &off, &[0x00, 0]])])), Invalid); // funcref into externref table
    assert_eq!(kind(&with_elems(&[cat(&[&[2, 2], &off, &[0x00, 0]])])), Invalid); // unknown table
    assert_eq!(kind(&with_elems(&[cat(&[&[0], &off, &[1, 2]])])), Invalid); // unknown function
    assert_eq!(kind(&with_elems(&[cat(&[&[0], &expr(&[0x42, 0]), &[0]])])), Invalid); // i64 offset
    assert_eq!(kind(&with_elems(&[cat(&[&[5, FUNCREF], &[1, 0xD0, EXTERNREF, END]])])), Invalid);
}

#[test]
fn data_count_and_data_sections() {
    let mut m = M::new();
    m.memory(1, None);
    m.data(&[&[0u8][..], &expr(&i32_const(8)), &[3, 1, 2, 3]].concat())
        .data(&[1, 2, 9, 9])
        .data(&[&[2u8, 0][..], &expr(&i32_const(0)), &[0]].concat());
    m.datacount = Some(3);
    let module = ok(&m.build());
    assert_eq!(module.data_segments().len(), 3);
    assert_eq!(module.data_segments()[0].bytes, vec![1, 2, 3]);
    assert_eq!(module.data_segments()[1].mode, DataMode::Passive);
    assert_eq!(module.data_count(), Some(3));

    let mut bad = m.clone();
    bad.datacount = Some(2);
    assert_eq!(kind(&bad.build()), Malformed);
    let mut bad = m.clone();
    bad.data(&[3, 0]);
    bad.datacount = None;
    assert_eq!(kind(&bad.build()), Malformed);
    let mut bad = m.clone();
    bad.data(&[&[2u8, 1][..], &expr(&i32_const(0)), &[0]].concat());
    bad.datacount = None;
    assert_eq!(kind(&bad.build()), Unsupported); // memory index 1
    let mut bad = m.clone();
    bad.mems.clear();
    assert_eq!(kind(&bad.build()), Invalid); // active segment, no memory
    let mut bad = m.clone();
    bad.data(&[1, 5, 1]); // 5 bytes declared, 1 present
    bad.datacount = None;
    assert_eq!(kind(&bad.build()), Malformed);
    // A data count section with no data section is fine when the count is 0.
    let mut zero = M::new();
    zero.datacount = Some(0);
    ok(&zero.build());
}

#[test]
fn section_order_and_duplicates() {
    let ty = (1u8, vec![1, 0x60, 0, 0]);
    let mem = (5u8, vec![1, 0, 1]);
    ok(&raw(&[ty.clone(), mem.clone()]));
    assert_eq!(kind(&raw(&[mem.clone(), ty.clone()])), Malformed);
    assert_eq!(kind(&raw(&[ty.clone(), ty.clone()])), Malformed);
    // The data count section goes between element and code sections.
    assert_eq!(kind(&raw(&[(10, vec![0]), (12, vec![0])])), Malformed);
    ok(&raw(&[(12, vec![0]), (10, vec![0])]));
    assert_eq!(kind(&raw(&[(14, vec![])])), Malformed);
    assert_eq!(kind(&raw(&[(13, vec![0])])), Unsupported); // tag section
}

#[test]
fn section_sizes_consumed_exactly() {
    // Type section with one byte too many.
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 0, 0, 0])])), Malformed);
    // Section size beyond the end of the module.
    let mut b = header();
    b.extend([1, 10, 1, 0x60, 0, 0]);
    assert_eq!(kind(&b), Malformed);
    // Section size cut short.
    let mut b = header();
    b.extend([1, 3, 1, 0x60, 0, 0]);
    assert_eq!(kind(&b), Malformed);
}

#[test]
fn custom_sections_are_skipped_whole() {
    let mut payload = name("name");
    payload.extend([0xFF, 0x00, 0x13, 0x60]);
    let custom = (0u8, payload);
    let ty = (1u8, vec![1, 0x60, 0, 0]);
    ok(&raw(&[custom.clone(), ty.clone(), custom.clone(), custom.clone()]));
    ok(&raw(&[(0, name(""))]));
    assert_eq!(kind(&raw(&[(0, vec![2, 0xC3, 0x28])])), Malformed); // name not UTF-8
    assert_eq!(kind(&raw(&[(0, vec![5, b'a'])])), Malformed); // name past the section
    assert_eq!(kind(&raw(&[(0, vec![])])), Malformed);
}

#[test]
fn leb128_is_strict() {
    // Binary format 5.2.2: at most ceil(N/7) bytes, unused bits zero (or sign).
    let mem = |limits: &[u8]| raw(&[(5, [&[1u8][..], limits].concat())]);
    ok(&mem(&[0, 0x80, 0x80, 0x80, 0x80, 0x00])); // 0, padded to five bytes
    assert_eq!(kind(&mem(&[0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00])), Malformed); // six bytes
    assert_eq!(kind(&mem(&[0, 0x80, 0x80, 0x80, 0x80, 0x10])), Malformed); // bit 32 set
    let max_u32 = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F];
    ok(&raw(&[(4, [&[1u8, FUNCREF, 1, 0][..], &max_u32].concat())])); // max u32::MAX

    let g = |c: &[u8]| raw(&[(6, [&[1u8, I32, 0][..], c, &[END]].concat())]);
    let g64 = |c: &[u8]| raw(&[(6, [&[1u8, I64, 0][..], c, &[END]].concat())]);
    ok(&g(&[0x41, 0xFF, 0xFF, 0xFF, 0xFF, 0x07])); // i32::MAX
    ok(&g(&[0x41, 0x80, 0x80, 0x80, 0x80, 0x78])); // i32::MIN
    ok(&g(&[0x41, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F])); // -1, padded
    assert_eq!(kind(&g(&[0x41, 0xFF, 0xFF, 0xFF, 0xFF, 0x4F])), Malformed); // sign bits disagree
    assert_eq!(kind(&g(&[0x41, 0x80, 0x80, 0x80, 0x80, 0x08])), Malformed);
    assert_eq!(kind(&g(&[0x41, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00])), Malformed);
    let mut min64 = vec![0x42];
    min64.extend([0x80; 9]);
    min64.push(0x7F);
    ok(&g64(&min64)); // i64::MIN
    let mut bad64 = vec![0x42];
    bad64.extend([0x80; 9]);
    bad64.push(0x01); // bit 64 set, sign bit clear
    assert_eq!(kind(&g64(&bad64)), Malformed);
    let mut long64 = vec![0x42];
    long64.extend([0x80; 10]);
    long64.push(0x00);
    assert_eq!(kind(&g64(&long64)), Malformed);
    assert_eq!(sleb(i64::MIN).len(), 10);
}

#[test]
fn huge_counts_are_rejected_before_allocating() {
    let wide = Limits { max_types: u32::MAX, ..Limits::default() };
    let b = raw(&[(1, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 0x60, 0, 0])]);
    assert_eq!(decode(&b, &wide).map(|_| ()).map_err(|e| e.kind), Err(Malformed));
    let b = func_module(&[], &[], &[(u32::MAX, I32), (u32::MAX, I32)], &[END]);
    let wide = Limits { max_locals: u32::MAX, ..Limits::default() };
    assert_eq!(decode(&b, &wide).map(|_| ()).map_err(|e| e.kind), Err(ErrorKind::Limit));
    let b = raw(&[(11, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 1, 0])]);
    assert!(decode(&b, &Limits { max_data_segments: u32::MAX, ..Limits::default() }).is_err());
}
