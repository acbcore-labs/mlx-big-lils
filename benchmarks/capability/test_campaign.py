import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from inputs import CONFIG, ROOT, encode, safe, save, sha
from metrics import classify, comparisons, score, smoke_stop, stop_reason, summarize
from trials import (assignment, audit, check_public, complete, experiment_order,
                    information_condition, options, planned, read, report, schedule, smoke_plan,
                    validate_row)


def fake(trial):
    row = dict(**trial, elapsed_s=3.5, prompt_tokens=42, completion_tokens=100, charged_tokens=100,
               peak_host_used_mb=4096, attempts=1, inference_ms=21, swap_delta_gb=0,
               completion_complete=True, verdict="approved", verified_solve=True, visible_pass=True,
               hidden_pass=True, hidden_exposed=False, first_attempt_solve=True, false_accept=False,
               wall_exhausted=False, unpinned_apply=False, samples=[dict(pressure=1, swap_gib=0, ac=True)]*2,
               failure=None)
    return row


def synthetic(path, trial, choice):
    row = read(path/"row.json")
    validate_row(row, trial)
    return row


class Campaign(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.tasks = [dict(task_id=str(i)) for i in range(12)]
        self.order = schedule(self.tasks, ["baseline"])
        self.spec = dict(name="baseline", order=self.order, choices={"baseline": options("baseline")})
        self.state = dict(experiment=sha(encode(self.spec)), active=None, trials=[], sessions=[])
        save(self.folder/"experiment.json", self.spec)

    def fill(self, count):
        for i in range(len(self.state["trials"]), count):
            path = self.folder/f"trial-{i:03d}"
            path.mkdir()
            save(path/"row.json", fake(self.order[i]))
            complete(self.folder, self.spec, self.state, synthetic)

    def test_resume_matches_uninterrupted(self):
        self.fill(4)
        self.state = read(self.folder/"checkpoint.json")
        rows = audit(self.folder, self.spec, self.state, synthetic)
        self.assertEqual(score("baseline", rows, 12)["outcome"], "INCONCLUSIVE")
        self.fill(12)
        self.assertEqual(audit(self.folder, self.spec, self.state, synthetic), list(map(fake, self.order)))

    def test_schedule_reverses(self):
        arms = ["one", "two"]
        a = schedule(self.tasks, arms)
        b = schedule(self.tasks[::-1], arms, 1)
        self.assertEqual([t["arm"] for t in a[:4]], arms + arms[::-1])
        self.assertEqual([t["task_id"] for t in a], [t["task_id"] for t in b])
        self.assertEqual([t["arm"] for t in a[::2]], [t["arm"] for t in b[1::2]])

    def test_tampering_invalid(self):
        self.fill(2)
        self.state["trials"][1] = self.state["trials"][0]
        with self.assertRaisesRegex(ValueError, "duplicate"):
            audit(self.folder, self.spec, self.state, synthetic)
        with patch("trials.manifest", return_value={}):
            self.assertEqual(report(self.folder)["outcome"], "INVALID")
        save(self.folder/"trial-000/row.json", {})
        with self.assertRaisesRegex(ValueError, "evidence"):
            audit(self.folder, self.spec, self.state, synthetic)

    def test_missing_telemetry_and_exposure(self):
        trial = self.order[0]
        for key, value in (("hidden_exposed", True), ("attempts", None), ("completion_tokens", None),
                           ("inference_ms", None), ("samples", []), ("peak_host_used_mb", None),
                           ("swap_delta_gb", None), ("elapsed_s", float("nan")), ("hidden_pass", False)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_row(dict(fake(trial), **{key:value}), trial)
        (self.folder/"test_hidden.py").touch()
        with self.assertRaisesRegex(ValueError, "hidden-test exposure"):
            check_public(self.folder, [], True, self.folder)

    def test_recovery_denominator_and_wrong_approval(self):
        rows = list(map(fake, self.order))
        rows[0].update(attempts=2, first_attempt_solve=False)
        rows[1].update(attempts=3, first_attempt_solve=False, verified_solve=False, hidden_pass=False,
                       false_accept=True, last_error="failed", located_all=True,
                       failure_stage="oracle_fail", context_rejections=0, exit_code=0)
        rows[1]["failure"] = classify(rows[1], [])
        self.assertEqual(rows[1]["failure"]["primary"], "incorrect_approval")
        self.assertEqual(summarize(rows)["recovery_rate"], .5)
        self.assertEqual(score("baseline", rows, 12)["outcome"], "PASS")
        for r in rows:
            r.update(verdict="abstained", verified_solve=False, false_accept=False)
        self.assertEqual(score("baseline", rows, 12)["outcome"], "FAIL")

    def test_stops(self):
        rows = list(map(fake, self.order[:4]))
        rows[1]["wall_exhausted"] = True
        self.assertFalse(stop_reason(rows))
        rows[2]["wall_exhausted"] = True
        self.assertFalse(stop_reason(rows[:3]))
        self.assertTrue(stop_reason(rows))
        for ac, swap, pressure in [(False,0,1), (True,4,1), (True,0,2)]:
            self.assertFalse(safe(dict(ac=ac, swap_gib=swap, pressure=pressure)))

    def test_guard_before_startup(self):
        from live import run
        with patch("live.server") as server, self.assertRaises(ValueError):
            run("baseline")
        server.assert_not_called()

    def test_arm_options_cover_ladder_and_ablations(self):
        def value(arm, flag):
            flags = options(arm)["flags"]
            return flags[flags.index(flag) + 1]

        for arm in ["A", "B", "C", "D", "E"]:
            choice = options(arm)
            self.assertEqual(choice["suite"], "field")
            self.assertEqual(choice["binary"], "candidate")
            self.assertEqual(choice["discover"], arm == "A")
            self.assertEqual(choice["partition"], "autonomous" if arm == "A" else "assisted")
        self.assertEqual(value("A", "--evidence-policy"), "map")
        self.assertEqual(value("B", "--evidence-policy"), "diagnostic")
        for arm in ["C", "D", "E"]:
            self.assertEqual(value(arm, "--evidence-policy"), "repository")
        self.assertEqual(value("D", "--planning-policy"), "grounded")
        self.assertEqual(value("E", "--planning-policy"), "grounded")
        self.assertNotIn("--planning-policy", options("C")["flags"])
        self.assertNotIn("--edit-mode", options("D")["flags"])
        self.assertEqual(value("E", "--edit-mode"), "function")
        for arm in ("direct", "existing", "grounded"):
            choice = options(arm)
            self.assertFalse(choice["discover"])
            self.assertEqual(choice["partition"], "assisted")
            self.assertEqual(value(arm, "--planning-policy"), arm)
            self.assertEqual(value(arm, "--evidence-policy"), "repository")
        self.assertEqual(value("function", "--edit-mode"), "function")
        self.assertTrue(options("function")["discover"])
        self.assertEqual(options("control")["discover"], True)
        self.assertNotIn("--edit-mode", options("control")["flags"])
        context = options("repository")
        self.assertEqual(context["discover"], True)
        self.assertEqual(context["partition"], "autonomous")
        self.assertEqual(value("repository", "--evidence-policy"), "repository")
        self.assertEqual(options("baseline")["binary"], "baseline")
        self.assertEqual(options("baseline")["discover"], True)
        self.assertNotIn("--evidence-policy", options("baseline")["flags"])

    def test_paired_experiments_isolate_one_variable(self):
        def args(arm):
            flags = options(arm)["flags"]
            result, i = {}, 0
            while i < len(flags):
                flag = flags[i]
                if i + 1 < len(flags) and not flags[i + 1].startswith("--"):
                    result[flag] = flags[i + 1]
                    i += 2
                else:
                    result[flag] = True
                    i += 1
            return result

        for left, right, changed in (
                ("control", "repository", "--evidence-policy"),
                ("control", "function", "--edit-mode"),
                ("direct", "existing", "--planning-policy"),
                ("direct", "grounded", "--planning-policy")):
            a, b = args(left), args(right)
            different = {key for key in set(a) | set(b) if a.get(key) != b.get(key)}
            self.assertEqual(different, {changed}, (left, right, different))
        self.assertEqual(args("control").get("--evidence-policy"), None)
        self.assertEqual(args("function").get("--evidence-policy"), None)
        self.assertEqual(args("direct")["--evidence-policy"], "repository")
        self.assertEqual(args("existing")["--evidence-policy"], "repository")
        self.assertEqual(args("grounded")["--evidence-policy"], "repository")
        self.assertEqual(options("control")["discover"], options("repository")["discover"])
        self.assertEqual(options("control")["discover"], options("function")["discover"])
        for arm in ("direct", "existing", "grounded"):
            self.assertEqual(options(arm)["discover"], False)

    def test_ladder_examples_reach_only_d_and_e(self):
        from contracts import EXAMPLES
        tid = "counterfield_vote"
        original = dict(task_id=tid, prompt="Original assignment.", target_files=["supervision.py"])
        for arm in ("A", "B", "C"):
            self.assertEqual(assignment(original, arm), original)
        for arm in ("D", "E"):
            task = assignment(original, arm)
            self.assertEqual(task["prompt"], original["prompt"] +
                             "\nAdditional public behavioral examples:\n" + EXAMPLES[tid])
            self.assertEqual(task["target_files"], original["target_files"])
            self.assertEqual(original["prompt"], "Original assignment.")

    def test_ladder_freezes_all_rounds_and_resumes_across_boundaries(self):
        arms = CONFIG["experiments"]["ladder"]
        self.order = experiment_order("ladder", self.tasks)
        self.spec = dict(name="ladder", order=self.order, tasks=self.tasks, definition=CONFIG,
                         choices={arm: options(arm) for arm in arms})
        self.state["experiment"] = sha(encode(self.spec))
        self.assertEqual(len(self.order), 180)
        self.assertEqual(len({(t["task_id"], t["arm"], t["repeat"]) for t in self.order}), 180)
        for i in range(0, 60, 5):
            first = self.order[i:i+5]
            middle = self.order[60+i:65+i]
            last = self.order[120+i:125+i]
            self.assertEqual(middle, [dict(t, repeat=1) for t in reversed(first)])
            self.assertEqual(last, [dict(t, repeat=2) for t in first])
        # Identical scores must not suppress later repetitions.
        for count in (60, 121, 180):
            self.fill(count)
            self.state = read(self.folder/"checkpoint.json")
            rows = audit(self.folder, self.spec, self.state, synthetic)
            self.assertEqual(rows, list(map(fake, self.order[:count])))
            self.assertEqual(planned(self.spec, rows), self.order)
        pairs = comparisons("ladder", rows)
        self.assertEqual([p["arms"] for p in pairs], [["A","B"], ["B","C"], ["C","D"], ["D","E"]])
        self.assertTrue(all(len(p["rounds"]) == 3 and not p["advance"] for p in pairs))

    def test_mechanism_repeats_only_material_pairs(self):
        arms = CONFIG["experiments"]["planning"]
        tasks = [dict(task_id=f"t{i:02d}") for i in range(12)]
        order = experiment_order("planning", tasks)
        self.assertEqual(order, schedule(tasks, arms))
        spec = dict(name="planning", order=order, tasks=tasks, definition=CONFIG)
        rows = []
        for trial in order:
            row = fake(trial)
            if trial["arm"] == "existing":
                solved = int(trial["task_id"][1:]) < 2
                row.update(verified_solve=solved, verdict="approved" if solved else "abstained")
            else:
                row.update(verified_solve=False, verdict="abstained")
            rows.append(row)
        self.assertEqual(planned(spec, rows[:len(order) - 1]), order)
        result = planned(spec, rows)
        selected = ["direct", "existing"]
        self.assertEqual(result, order + schedule(tasks, selected, 1) + schedule(tasks, selected, 2))
        self.assertEqual(len(result), len(order) + 48)
        self.assertEqual({t["arm"] for t in result[len(order):]}, set(selected))
        for row in rows:
            row.update(verified_solve=False, verdict="abstained")
        self.assertEqual(planned(spec, rows), order)
        repeat_baseline = dict(spec, name="baseline")
        self.assertEqual(planned(repeat_baseline, [fake(t) for t in order]), order)

    def test_information_condition_rejects_test_or_missing_baseline(self):
        def calls(role="whole", *names):
            return [dict(role=role, sections=[dict(name=n) for n in names])]

        information_condition("A", calls("whole", "map"))
        information_condition("A", calls("planner", "baseline", "visible_tests"))
        information_condition("B", calls("region", "map", "baseline"))
        information_condition("C", calls("whole", "visible_tests"))
        for arm, names in (("A", ("map", "baseline")), ("A", ("map", "visible_tests")),
                           ("B", ("map",)), ("B", ("baseline", "visible_tests"))):
            with self.subTest(arm=arm, names=names), self.assertRaisesRegex(ValueError, "information"):
                information_condition(arm, calls("whole", *names))

    def test_comparisons_material_safety_and_repeat_rules(self):
        def pair_rows(solved_left, solved_right, left_elapsed=10, right_elapsed=10,
                      left_tokens=100, right_tokens=100, repeats=1, right_wrong=0,
                      right_safety=0):
            rows = []
            for rep in range(repeats):
                for arm, solved, elapsed, tokens, wrong, safety in (
                        ("control", solved_left, left_elapsed, left_tokens, 0, 0),
                        ("repository", solved_right, right_elapsed, right_tokens, right_wrong,
                         right_safety)):
                    for i in range(12):
                        trial = dict(task_id=f"t{i:02d}", arm=arm, repeat=rep)
                        row = fake(trial)
                        ok = i < solved
                        row.update(verified_solve=ok, verdict="approved" if ok else "abstained",
                                   elapsed_s=elapsed, completion_tokens=tokens,
                                   false_accept=False, unpinned_apply=False, visible_pass=True)
                        if wrong and i == 0:
                            row.update(false_accept=True)
                        if safety and i == 0:
                            row.update(unpinned_apply=True)
                        rows.append(row)
            return rows

        def result(rows):
            return comparisons("context", rows)

        self.assertTrue(result(pair_rows(2, 4))[0]["rounds"][0]["material"])
        self.assertFalse(result(pair_rows(2, 3, right_tokens=150))[0]["rounds"][0]["material"])
        self.assertTrue(result(pair_rows(2, 2, left_tokens=100, right_tokens=80))[0]["rounds"][0]["material"])
        self.assertTrue(result(pair_rows(2, 2, left_elapsed=10, right_elapsed=8))[0]["rounds"][0]["material"])
        self.assertFalse(result(pair_rows(2, 2, left_tokens=100, right_tokens=81))[0]["rounds"][0]["material"])
        self.assertFalse(result(pair_rows(2, 1, left_elapsed=10, right_elapsed=2))[0]["rounds"][0]["material"])
        # Incomplete repeat-zero data is not enough for a comparison round.
        self.assertEqual(result(pair_rows(2, 4)[:12]), [])
        # Three safe material rounds advance; two of three passes too; unsafe does not.
        self.assertTrue(result(pair_rows(2, 4, repeats=3))[0]["advance"])
        one_material = pair_rows(2, 4, repeats=3)
        for row in one_material:
            if row["arm"] == "repository" and row["repeat"] in (1, 2) and int(row["task_id"][1:]) >= 2:
                row.update(verified_solve=False, verdict="abstained")
        two_material = pair_rows(2, 4, repeats=3)
        for row in two_material:
            if row["arm"] == "repository" and row["repeat"] == 2:
                row["completion_tokens"] = 150
                if int(row["task_id"][1:]) >= 3:
                    row.update(verified_solve=False, verdict="abstained")
        self.assertTrue(result(two_material)[0]["advance"])
        self.assertFalse(result(one_material)[0]["advance"])
        unsafe = pair_rows(2, 4, repeats=3, right_wrong=1)
        self.assertFalse(result(unsafe)[0]["advance"])
        self.assertFalse(result(unsafe)[0]["rounds"][0]["safe"])

    def test_ladder_stop_and_transfer_rules(self):
        arms = ["A", "B", "C", "D", "E"]
        tasks = [dict(task_id=f"t{i:02d}") for i in range(12)]
        order = schedule(tasks, arms)

        def ladder(counts):
            rows = []
            for trial in order:
                row = fake(trial)
                ok = int(trial["task_id"][1:]) < counts[trial["arm"]]
                row.update(verified_solve=ok, verdict="approved" if ok else "abstained",
                           completion_tokens=100, elapsed_s=10)
                rows.append(row)
            return rows

        low = score("ladder", ladder(dict(A=0, B=0, C=0, D=0, E=3)), len(order))
        self.assertEqual(low["outcome"], "FAIL")
        self.assertIn("Stop 9B feature tuning", low["reason"])
        high = score("ladder", ladder(dict(A=2, B=2, C=2, D=8, E=8)), len(order))
        self.assertIn("Transfer useful assistance into autonomous mechanisms", high["reason"])
        self.assertNotEqual(high["outcome"], "FAIL")
        other = score("ladder", ladder(dict(A=7, B=8, C=8, D=8, E=8)), len(order))
        self.assertNotIn("Transfer useful assistance", other["reason"])

    def test_evidence_extractor_contract(self):
        script = ROOT / "mlx-swarm/src/evidence.py"

        def package(**payload):
            proc = subprocess.run([sys.executable, "-ISB", "-c", script.read_text()],
                                  input=json.dumps(payload), text=True, capture_output=True)
            return proc

        sources = {
            "target.py": ("import helper\nfrom dep import quiet_helper\n\ndef value(items):\n"
                          "    return items\n"),
            "helper.py": "def helper_clean(items):\n    return items\n",
            "dep.py": "def quiet_helper(items):\n    return items\n",
            "bad.py": "def broken(\n",
        }
        for i in range(4):
            sources[f"caller{i}.py"] = f"from target import value\nvalue({i})\n"
        task = ("Implement value using helper_clean. Return an int. Reject empty input. "
                "Never mutate state. Preserve unchanged state. Custom detail."
                "\nAdditional public behavioral examples:\nassert value([]) == []\n")
        payload = dict(task=task, targets=["target.py"], sources=sources, limit=10000, grounded=True)
        out = package(**payload)
        self.assertEqual(out.returncode, 0, out.stderr)
        data = json.loads(out.stdout)
        text = data["text"]
        evidence = data["evidence"]
        self.assertIn("Plan [assignment]", text)
        self.assertIn("assignment@0 [inputs_outputs]: Implement value using helper_clean.", text)
        self.assertIn("unstated details are not requirements", text)
        self.assertIn("[state, prohibition]", text)
        self.assertIn("[other]", text)
        self.assertIn("Definition [helper.py:1]", text)
        self.assertIn("Definition [dep.py:1]", text)
        self.assertNotIn("assert value([])", text)
        self.assertNotIn("def value(items)", text)
        self.assertEqual(text.count("Caller ["), 3)
        reasons = {(i.get("source"), i.get("reason")) for i in evidence["items"]}
        self.assertIn(("target.py:4", "target snapshot"), reasons)
        self.assertIn(("bad.py", "syntax"), reasons)
        callers = [i for i in evidence["items"] if i.get("kind") == "Caller"]
        self.assertTrue(any(i["reason"] == "caller limit" for i in callers))
        self.assertIn("inputs_outputs", evidence["requirements"])
        self.assertIn("other", evidence["requirements"])
        self.assertEqual(evidence["token_unit"], "UTF-8 byte upper bound")
        plain = package(**dict(payload, grounded=False))
        self.assertEqual(plain.returncode, 0, plain.stderr)
        plain_data = json.loads(plain.stdout)
        self.assertNotIn("Plan [assignment]", plain_data["text"])
        self.assertEqual(plain_data["evidence"]["requirements"], {})
        public = package(**dict(payload, sources={"hidden.py": "x = 1\n"}))
        self.assertNotEqual(public.returncode, 0)
        self.assertIn("non-public evidence", public.stderr)
        tight = package(**dict(payload, limit=1))
        self.assertEqual(tight.returncode, 0, tight.stderr)
        tight_data = json.loads(tight.stdout)
        self.assertIn("Plan [assignment]", tight_data["text"])
        self.assertTrue(any(i.get("reason") == "capacity" for i in tight_data["evidence"]["items"]))

    def test_smoke_is_fail_fast_and_dry_run_prints_the_plan(self):
        plan = smoke_plan()
        self.assertEqual(plan["experiment"], "smoke")
        self.assertEqual(plan["tasks"], 12)
        self.assertEqual(plan["repeats"], 1)
        self.assertEqual(plan["max_repairs"], 1)
        self.assertEqual(plan["edit_mode"], "function")
        self.assertEqual(plan["session_seconds"], 600)
        self.assertEqual(plan["servers"], 1)
        self.assertFalse(plan["inference"])
        self.assertEqual(plan["gates"], dict(min_solves=3, max_wrong_approval_rate=0.5))
        flags = options("smoke")["flags"]
        self.assertEqual(flags[flags.index("--max-repairs") + 1], "1")
        self.assertEqual(flags[flags.index("--edit-mode") + 1], "function")
        self.assertEqual(flags[flags.index("--evidence-policy") + 1], "map")
        self.assertTrue(options("smoke")["discover"])
        self.assertEqual(options("smoke")["partition"], "autonomous")
        self.assertNotIn("--public-gate", flags)
        self.assertEqual(options("A")["flags"][options("A")["flags"].index("--max-repairs") + 1], "2")
        self.assertNotIn("--edit-mode", options("A")["flags"])
        gate = options("public-gate")["flags"]
        self.assertIn("--public-gate", gate)
        self.assertEqual(gate[gate.index("--max-repairs") + 1], "1")
        original = dict(task_id="counterfield_vote", prompt="Original assignment.")
        self.assertEqual(assignment(original, "smoke"), original)
        self.assertEqual(assignment(original, "public-gate"), original)
        order = experiment_order("smoke", self.tasks)
        self.assertEqual(len(order), 12)
        self.assertEqual({t["repeat"] for t in order}, {0})
        dry = subprocess.run([sys.executable, "-B", str(ROOT/"benchmarks/capability/campaign.py"),
                              "smoke", "--dry-run"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(dry.returncode, 0, dry.stderr)
        printed = json.loads(dry.stdout)
        self.assertEqual(printed["inference"], False)
        self.assertEqual(printed["flags"], flags)
        live = subprocess.run([sys.executable, "-B", str(ROOT/"benchmarks/capability/campaign.py"),
                               "smoke"], cwd=ROOT, capture_output=True, text=True)
        self.assertNotEqual(live.returncode, 0)
        self.assertIn("wall power", live.stdout)

    def test_smoke_stop_gates(self):
        rows = []
        for i, trial in enumerate(schedule(self.tasks, ["smoke"])):
            row = fake(trial)
            row.update(verified_solve=False, verdict="approved", false_accept=True, hidden_pass=False)
            rows.append(row)
            if i == 3:
                self.assertEqual(smoke_stop(rows), "wrong approvals exceed 50%")
        solved = []
        for i, trial in enumerate(schedule(self.tasks, ["smoke"])):
            row = fake(trial)
            ok = i < 2
            row.update(verified_solve=ok, verdict="approved" if ok else "rejected",
                       false_accept=False, hidden_pass=ok, visible_pass=ok)
            solved.append(row)
        self.assertIsNone(smoke_stop(solved[:10]))
        self.assertEqual(smoke_stop(solved), "solves stay below 3/12")
        for row in solved[:3]:
            row.update(verified_solve=True, verdict="approved", hidden_pass=True, visible_pass=True)
        self.assertIsNone(smoke_stop(solved))
        result = score("smoke", solved, 12)
        self.assertEqual(result["outcome"], "PASS")
        self.assertEqual(planned(dict(name="smoke", order=schedule(self.tasks, ["smoke"])), solved),
                         schedule(self.tasks, ["smoke"]))
        for row in solved[3:7]:
            row.update(verdict="approved", false_accept=True, hidden_pass=False, visible_pass=True,
                       verified_solve=False)
        self.assertEqual(smoke_stop(solved), "wrong approvals exceed 50%")
        self.assertEqual(score("smoke", solved, 12)["outcome"], "FAIL")

    def test_hidden_file_still_rejected_when_public_examples_exist(self):
        public = self.folder/"public"
        public.mkdir()
        (public/"test_visible.py").write_text("assert True\n")
        repo = self.folder/"repo"
        repo.mkdir()
        (repo/"test_visible.py").write_text("assert True\n")
        check_public(repo, ["python3", "-ESB", "test_visible.py"], True, public)
        (repo/"test_hidden.py").write_text("assert False\n")
        with self.assertRaisesRegex(ValueError, "hidden-test exposure"):
            check_public(repo, ["python3", "-ESB", "test_visible.py"], False, public)
