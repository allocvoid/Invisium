//! The remaining insertion-mode rules: "in head noscript", ruby, script escapes, framesets,
//! select content, attribute merging on `<html>` / `<body>`, text after the body.

use super::testdump::{doc_dump, doc_dump_with, lines};

#[test]
fn noscript_in_the_head() {
    // scripting off: "in head noscript"
    assert_eq!(
        doc_dump("<head><noscript><link><style>x</style><!--c--></noscript></head>"),
        lines(&[
            "<html>",
            "  <head>",
            "    <noscript>",
            "      <link>",
            "      <style>",
            "        \"x\"",
            "      <!-- c -->",
            "  <body>",
        ])
    );
    // anything else closes the noscript and the head
    assert_eq!(
        doc_dump("<head><noscript><p>x"),
        lines(&["<html>", "  <head>", "    <noscript>", "  <body>", "    <p>", "      \"x\""])
    );
    // scripting on: raw text
    assert_eq!(
        doc_dump_with("<head><noscript><p>x</noscript>", true),
        lines(&["<html>", "  <head>", "    <noscript>", "      \"<p>x\"", "  <body>"])
    );
}

#[test]
fn ruby_annotations() {
    assert_eq!(
        doc_dump("<ruby>a<rb>b<rt>c<rtc>d<rp>e</ruby>f"),
        lines(&[
            "<html>",
            "  <head>",
            "  <body>",
            "    <ruby>",
            "      \"a\"",
            "      <rb>",
            "        \"b\"",
            "      <rt>",
            "        \"c\"",
            "      <rtc>",
            "        \"d\"",
            "        <rp>",
            "          \"e\"",
            "    \"f\"",
        ])
    );
    assert_eq!(
        doc_dump("<ruby>a<rt>b<rt>c<rp>d"),
        lines(&[
            "<html>", "  <head>", "  <body>", "    <ruby>", "      \"a\"",
            "      <rt>", "        \"b\"", "      <rt>", "        \"c\"", "      <rp>", "        \"d\"",
        ])
    );
}

#[test]
fn script_data_escapes() {
    assert_eq!(
        doc_dump("<script><!--<script></script>x--></script>y"),
        lines(&[
            "<html>",
            "  <head>",
            "    <script>",
            "      \"<!--<script></script>x-->\"",
            "  <body>",
            "    \"y\"",
        ])
    );
    assert_eq!(
        doc_dump("<script><!--a</script>b"),
        lines(&["<html>", "  <head>", "    <script>", "      \"<!--a\"", "  <body>", "    \"b\""])
    );
}

#[test]
fn framesets() {
    assert_eq!(
        doc_dump("<!doctype html><frameset cols=1><frame><noframes>x</noframes></frameset> <!--c-->"),
        lines(&[
            "<!DOCTYPE html>",
            "<html>",
            "  <head>",
            "  <frameset>",
            "    cols=\"1\"",
            "    <frame>",
            "    <noframes>",
            "      \"x\"",
            "  \" \"",
            "  <!-- c -->",
        ])
    );
    // text before it makes a body; a later frameset is ignored
    assert_eq!(doc_dump("<p>x<frameset>"), lines(&["<html>", "  <head>", "  <body>", "    <p>", "      \"x\""]));
    // the frameset replaces a body that has nothing that rules it out yet
    assert_eq!(doc_dump("<div><frameset>"), lines(&["<html>", "  <head>", "  <frameset>"]));
}

#[test]
fn select_content_follows_the_in_select_mode() {
    // this parser implements the classic "in select" modes (not the 2025 customizable select)
    assert_eq!(
        doc_dump("<select><div>x</div><option>a<optgroup><option>b</select>"),
        lines(&[
            "<html>",
            "  <head>",
            "  <body>",
            "    <select>",
            "      \"x\"",
            "      <option>",
            "        \"a\"",
            "      <optgroup>",
            "        <option>",
            "          \"b\"",
        ])
    );
    assert_eq!(
        doc_dump("<select><option>a<input>"),
        lines(&["<html>", "  <head>", "  <body>", "    <select>", "      <option>", "        \"a\"", "    <input>"])
    );
    assert_eq!(doc_dump("<select><select>x"), lines(&["<html>", "  <head>", "  <body>", "    <select>", "    \"x\""]));
}

#[test]
fn html_and_body_start_tags_merge_attributes() {
    assert_eq!(
        doc_dump("<html a=1><body b=1><html c=2 a=3><body d=4 b=5>"),
        lines(&["<html>", "  a=\"1\"", "  c=\"2\"", "  <head>", "  <body>", "    b=\"1\"", "    d=\"4\""])
    );
}

#[test]
fn text_and_comments_after_the_body() {
    assert_eq!(
        doc_dump("<body>a</body> b<!--c-->"),
        lines(&["<html>", "  <head>", "  <body>", "    \"a b\"", "    <!-- c -->"])
    );
    assert_eq!(
        doc_dump("<body>a</body></html> <!--c-->d"),
        lines(&["<html>", "  <head>", "  <body>", "    \"a d\"", "<!-- c -->"])
    );
    assert_eq!(
        doc_dump("<body>a</body></html>\n<!--c-->"),
        lines(&["<html>", "  <head>", "  <body>", "    \"a", "\"", "<!-- c -->"])
    );
}
