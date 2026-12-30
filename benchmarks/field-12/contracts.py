"""Extra public examples for exposed development tasks. Never use as blind tests."""
from pathlib import Path
import shutil
import tempfile

from prepare import HERE, MODULES, PINS, extract, render

EXAMPLES = {
    "counterfield_vote": """
assert vote(False,1,5,[7,2,7],source="local") == dict(
    holds=False, observed=1, threshold=5, supporting_seqs=[2,7], source="local")
""",
    "counterfield_expand": """
edges = [("b","a","requires_current"), ("c","b","requires_current"), ("d","c","pinned")]
assert expand(edges, [("a","r","v",3)]) == dict(a=[("r","v",3)], b=[("r","v",3)], c=[("r","v",3)], d=[])
reject(expand, edges + [("a","d","pinned")], [])
""",
    "sopher_fields": """
assert fields(dict(stop="stop", text=" Jo  k a b 2 "), "Jo!") == ("Jo","k",["a","b","2"])
for text in ("Jo k", "Jo k a b c d", "Jo k café", "Jo k a-b"):
    reject(fields, dict(stop="stop", text=text), "Jo!")
reject(fields, dict(stop="stop", text="Jo k 1"), "Jon")
""",
    "mlx_strip_thinking": """
for start, end in THINK_PAIRS:
    assert strip_thinking(" a" + start + "1" + end + "b" + start + "2") == "ab"
""",
    "mlx_extract_code_block": """
fence = chr(96) * 3
blocks = "".join(fence + tag + "\\n " + tag + " \\n" + fence + "\\n" for tag in ("rs","c++","py"))
assert extract_code_block(blocks, "py") == "py"
assert extract_code_block(blocks, "java") == "c++"
assert extract_code_block("<think>draft</think> plain ", "py") == "plain"
""",
    "counterfield_expected": """
for order in ([], ["a'b"], [4, 2, 4]):
    assert expected(dict(role="plan", order=order)) == f"def plan():\\n    return {tuple(order)!r}\\n"
assert expected(dict(role="review", formulas=[[-2, 1], [1, 5]])) == "def review():\\n    return (-5, 8)\\n"
""",
    "counterfield_verify": """
good = expected(s)
assert verify(s, "# comment\\n" + good) is True
for bad in (None, b"x", "def", good + " " * 4096, good + "pass", "(" * 500 + ")" * 500):
    assert verify(s, bad) is False
""",
    "sopher_parse_question": """
for key in ("distance", "turn", "color", "status", "copy"):
    assert parse_question(dict(stop="stop", text=f"Jo {key} 0"), "Jo?") == ["Jo", key, 0]
    for phrase in ("", "at time 01", "at time 10", "at time 1 at time 1", "cat time 1", "at time 1x"):
        reject(parse_question, dict(stop="stop", text=f"Jo {key} 1"), "Jo " + phrase)
""",
    "sopher_parse_event": """
for value in ("red", "blue"):
    raw = dict(stop="stop", text=f"Jo color {value} 4 99")
    assert parse_event(raw, f"Jo {value} 4 onward", []) == ["Jo","color",value,4,99,"set",0]
    reject(parse_event, raw, f"Jo {value} 5 onward", [])
for text in ("Jo turn Y", "Jo color red 4 4", "Jo status green", "Jo distance red"):
    reject(parse_event, dict(stop="stop", text=text), text, [])
""",
    "sopher_state": """
events = [["B","k","x",0,8,"set",0], ["A","k","a",1,4,"set",0],
          ["A","k","b",2,6,"set",0], ["A","k","-",3,5,"withdraw",2],
          ["A","q","x",0,8,"set",0]]
for t, active in enumerate([{}, {2:"a"}, {2:"a",3:"b"}, {3:"b"}, {3:"b"}, {3:"b"}, {}]):
    assert state(events, ["A","k",t]) == active
""",
    "mlx_policy_metrics": """
events = [dict(event="settings", audit_policy=p) for p in ("a","b")]
events += [dict(event="winner_audit", status=s) for s in ("x","y")]
events += [dict(event="post_audit_repair"), dict(event="caller_inconclusive")]
assert policy_metrics(events) == dict(audit_policy="a", winner_audit="x", repaired=True, caller_inconclusive=True)
""",
    "mlx_context_metrics": """
events = [dict(event="attempt", attempt=i) for i in (1,2)]
events += [dict(event="attempt_result", attempt=i, passed=True) for i in (1,2)]
events.append(dict(event="inference", ok=False, overflow=True, sections=[dict(reduction="cut")]))
m = context_metrics(dict(schema=2, events=events, prompt_complete=False, cache_complete=False,
                         completion_complete=True, prompt_tokens=9, cached_tokens=3))
assert m["prompt_tokens"] is None and m["cached_tokens"] is None
for key in ("repair_attempts","repair_successes","inference_failures","context_overflows","reduced_sections"):
    assert m[key] == 1
""",
    "py_06": """
for v in ("a=b=c", "", "abc", "=x"):
    for quote in ("", "'", '"'):
        assert parse_env_line(f" K = {quote}{v}{quote} ") == ("K",v)
assert parse_env_line("# ignored=1") is None
assert parse_env_line("K='abc") == ("K","'abc")
""",
    "rs_04": """
#[test]
fn contract_boundaries() {
    let s = "é水🦀a";
    for n in 0..=s.len()+1 {
        let end = (0..=n).rev().find(|&i| s.is_char_boundary(i)).unwrap();
        assert_eq!(truncate_utf8(s,n), &s[..end]);
    }
}
""",
    "rs_05": """
#[test]
fn contract_components() {
    for p in ["", "   ", "/root", "..", "../a", "b/..", "a/../b"] {
        assert!(safe_path_join(p).is_err());
    }
    for p in ["lib/a", "notes..txt", ".config"] {
        assert_eq!(safe_path_join(p).unwrap(), p);
    }
}
""",
    "rs_07": """
#[test]
fn contract_decision() {
    use audit::AuditState::*;
    for (s, ok) in [(Disabled,true),(Approved,true),(Unavailable,false),(Vetoed,false)] {
        assert_eq!(s.can_apply(), ok);
        assert_eq!(decide_apply(Some(s)), ok);
    }
    assert!(!decide_apply(None));
}
""",
}


def install(repo, name):
    target = repo / ("lib.rs" if name.startswith("rs_") else "test_visible.py")
    if target.is_symlink() or not target.is_file():
        raise ValueError("missing contract target")
    with target.open("a") as stream:
        stream.write("\n" + EXAMPLES[name])


def reference(task, src, run):
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        shutil.copytree(src / "buggy", repo, dirs_exist_ok=True)
        if "project" in task:
            project, path = task["project"], task["source"]
            roots = dict(mlx=HERE.parents[1], counterfield=Path.home() / "Projects/Counterfield",
                         sopher=Path.home() / "Projects/sopher")
            defs = extract(roots[project], PINS[project], path, MODULES[project][path])
            (repo / Path(path).name).write_text(render(path, defs))
        else:
            for path in task["target_files"]:
                shutil.copy2(src / "reference" / path, repo / path)
        install(repo, task["task_id"])
        if not run(repo):
            raise ValueError("reference failed " + task["task_id"])
