// Model-free control for literal source text passing through the response parser.
use mlx_swarm::{function::Function, region, thinking};
use std::io::{self, Read};

fn parse(source: &str) -> String {
    let raw = format!("```python\n{source}\n```");
    let split = thinking::split_thinking(&raw);
    region::extract_single_code_block(&split.content).expect("invalid response")
}

fn main() {
    let file = std::env::args().nth(1).expect("stub path");
    let stub = std::fs::read_to_string(&file).expect("read stub");
    let mut reference = String::new();
    io::stdin().read_to_string(&mut reference).unwrap();
    let (before, after) = stub
        .split_once("    raise NotImplementedError(\"field task\")")
        .expect("missing stub");
    let body = reference
        .strip_prefix(before)
        .and_then(|s| s.strip_suffix(after))
        .expect("reference differs outside stub");
    let start = before.lines().count();
    let span = region::extract_region(&file, &stub, start, start + 1, 0).unwrap();
    let spliced = region::splice_region(&stub, &span, &parse(body)).unwrap();
    let whole = parse(reference.trim_end_matches('\n')) + "\n";
    let task = std::env::args().nth(2).expect("task prompt");
    let site = Function::locate(&file, &task, &stub).unwrap();
    let answer = Function::locate(&file, &task, &reference).unwrap();
    let updated =
        region::splice_region(&stub, &site.region, &parse(&answer.region.editable_text)).unwrap();
    site.validate(&stub, &updated).unwrap();
    println!(
        "whole={} body={} function={}",
        whole == reference,
        spliced == reference,
        updated == reference
    );
    assert!(whole == reference && spliced == reference && updated == reference);
}
