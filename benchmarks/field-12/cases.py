"""Development contracts. Each test group runs in a fresh Python process."""
from typing import NamedTuple


class Case(NamedTuple):
    project: str
    function: str
    category: str
    prompt: str
    visible: str
    hidden: str


CASES = [
    Case("counterfield", "vote", "evidence",
         "Implement vote. Return holds, observed, threshold, sorted unique supporting_seqs "
         "from support, and all extra details as top-level dictionary fields.",
         "assert vote(True,3,2,[2,1]) == dict(holds=True, observed=3, threshold=2, supporting_seqs=[1,2])",
         """s = [4,2,4]
assert vote(False,0,5,iter(s), source='a') == dict(holds=False, observed=0, threshold=5, supporting_seqs=[2,4], source='a')
assert vote(False,None,1,[])['supporting_seqs'] == []"""),
    Case("counterfield", "expand", "graph",
         "Implement expand. Map every node to sorted unique (resource,version,generation) "
         "from direct (node,resource,version,generation) bindings and transitive parents. "
         "Edges are (child,parent,mode). Inherit only requires_current. Pinned edges "
         "('pinned') still count for cycles. Reject cycles, unknown modes and conflicting "
         "versions or generations of one resource per node with ValueError.",
         """assert expand([('b','a','requires_current')],[('a','r','v',1)]) == {'a':[('r','v',1)],'b':[('r','v',1)]}""",
         """m = 'requires_current'
r = ('r','v',1)
assert expand([('c','b',m),('b','a',m),('d','c','pinned')],[('a',*r),('b',*r)]) == dict(a=[r],b=[r],c=[r],d=[])
reject(expand,[('a','b',m),('b','a','pinned')],[])
reject(expand,[('a','b','bad')],[])
reject(expand,[('b','a',m)],[('a',*r),('b','r','v',2)])"""),
    Case("counterfield", "expected", "rendering",
         "Implement expected(spec) returning Python source with four spaces indent and "
         "final newline. plan role defines plan() returning tuple(order), review defines "
         "review() returning a tuple of 3*a+b for each pair in formulas. Otherwise "
         "define quote(x) returning x * a + b for formula [a,b]. Render literals with repr.",
         r"""assert expected(dict(role='quote',formula=[2,3])) == 'def quote(x):\n    return x * 2 + 3\n'""",
         r"""assert expected(dict(role='plan',order=['x'])) == "def plan():\n    return ('x',)\n"
assert expected(dict(role='review',formulas=[[2,1],[-1,0]])) == 'def review():\n    return (7, -3)\n'"""),
    Case("counterfield", "verify", "validation",
         "Implement verify as a Boolean AST equivalence check against expected(spec). "
         "Never execute supplied code. Reject nonstrings, syntax errors, invalid or "
         "overly recursive input and sources over 4096 characters.",
         """s = dict(role='quote',formula=[2,3])
assert verify(s,'def quote(x): return x*2+3')
assert not verify(s,'def quote(x): return x*2+4')""",
         """s = dict(role='plan',order=[])
for bad in [None,'def',expected(s)+'pass',expected(s)+' '*4096]:
    assert verify(s,bad) is False
assert verify(s,'# note\\ndef plan(): return ()') is True"""),
    Case("sopher", "fields", "parsing",
         "Implement fields. Require raw stop equal to 'stop'. Strip raw text then "
         "accept 3 to 5 ASCII alphanumeric tokens separated by spaces. First must be "
         "alphabetic and match a whole word in source. Return (name,key,list of values). "
         "Raise ValueError on violations.",
         """assert fields(dict(stop='stop',text=' Kim  status red '),'Kim.') == ('Kim','status',['red'])""",
         r"""for text in ['Kim status','Kim status red!', 'Kim\tstatus red','Kim a b c d e','K a b']:
    reject(fields,dict(stop='stop',text=text),'Kim')
reject(fields,dict(stop='length',text='Kim a b'),'Kim')
assert fields(dict(stop='stop',text='Kim color red 1 3'),'Kim')[2] == ['red','1','3']"""),
    Case("sopher", "parse_question", "temporal",
         "Implement parse_question using fields. Allow distance, turn, color, status or copy "
         "with one decimal time. Return [name,key,int time]. Require exactly one matching "
         "whole 'at time N' phrase with canonical digits, or no phrase for zero. Raise ValueError otherwise.",
         """assert parse_question(dict(stop='stop',text='Kim status 3'),'Kim at time 3?') == ['Kim','status',3]""",
         """r = dict(stop='stop',text='Kim turn 0')
assert parse_question(r,'Kim?') == ['Kim','turn',0]
for q in ['Kim at time 1','Kim at time 0 at time 0']:
    reject(parse_question,r,q)
for t in ['Kim color 3','Kim other 0','Kim status 0 0','Kim copy x']:
    reject(parse_question,dict(stop='stop',text=t),'Kim')"""),
    Case("sopher", "state", "replay",
         "Implement state. For query [subject,key,time] return a dict mapping original "
         "1-based event positions to active values. Events are [subject,key,value,start,end,op,ref]. "
         "Filter by subject, key and half-open interval. A withdraw removes ref if present. "
         "Other events add their own value.",
         """assert state([['a','k','r',0,4,'set',0]],['a','k',0]) == {1:'r'}""",
         """events = [[s,k,v,0,e,'set',0] for s,k,v,e in [('b','k','x',9),('a','k','y',2),('a','k','z',9),('a','k','w',9),('a','p','x',9)]]
events.append(['a','k','-',1,9,'withdraw',3])
assert state(events,['a','k',2]) == {4:'w'}
assert state(events,['a','k',0]) == {2:'y',3:'z',4:'w'}"""),
    Case("sopher", "parse_event", "validation",
         "Implement parse_event using fields and number. Return [name,key,value,start,end,'set',0] "
         "with string value copied from a source word, default [0,99). Require one value "
         "except color has two additional decimal endpoints in increasing order copied from "
         "source (onward requires end 99). Allow distance decimal, turn X/Z, status/color/copy "
         "red or blue. For withdraw require word withdraws and a valid 1-based reference to "
         "same subject status set in previous (may contain None). Return "
         "[name,'status','-',0,99,'withdraw',ref]. Raise ValueError on invalid input.",
         """assert parse_event(dict(stop='stop',text='Kim status red'),'Kim reports red.',[]) == ['Kim','status','red',0,99,'set',0]""",
         """def event(t,line,prev=None):
    return parse_event(dict(stop='stop',text='Kim '+t),'Kim '+line,prev or [])
assert event('color blue 4 99','blue from 4 onward')[3:5] == [4,99]
assert event('withdraw 1','withdraws 1',[event('status red','red')]) == ['Kim','status','-',0,99,'withdraw',1]
reject(event,'withdraw 1','withdraws 1',[None])
for t in ['color red 5 4','turn Y','distance red','status yellow']:
    reject(event,t,t)
reject(event,'copy blue','red')"""),
    Case("mlx", "strip_thinking", "parsing",
         "Implement strip_thinking. For each tag pair in THINK_PAIRS remove all "
         "non-nested spans including tags. Drop the tail after an unmatched opener. Strip outer whitespace.",
         "assert strip_thinking(' <think>x</think> yes ') == 'yes'",
         """assert strip_thinking('a<thought>x</thought>b<thought>y</thought>c') == 'abc'
assert strip_thinking('a<|channel>thoughtx<channel|>b<think>oops') == 'ab'"""),
    Case("mlx", "extract_code_block", "parsing",
         "Implement extract_code_block. Strip thinking then search triple-backtick "
         "fences in priority order requested language, c++, rs, generic. Skip the "
         "opening line, return stripped body up to closing fence. Fall back to cleaned text.",
         r"""assert extract_code_block('Intro\n```py\nx = 1\n```','py') == 'x = 1'""",
         r"""assert extract_code_block('<think>x</think> raw','rs') == 'raw'
assert extract_code_block('```rs\na\n```\n```cpp\nb\n```','cpp') == 'b'
assert extract_code_block('```c++\nx\n```','cpp') == 'x'
assert extract_code_block('```py\nx','py') == '```py\nx'"""),
    Case("mlx", "policy_metrics", "telemetry",
         "Implement policy_metrics(events). Return audit_policy from first settings, "
         "winner_audit status from first winner_audit (missing fields or events yield None), "
         "and booleans caller_inconclusive and repaired indicating presence of "
         "caller_inconclusive and post_audit_repair events respectively.",
         "assert policy_metrics([]) == dict(audit_policy=None,winner_audit=None,caller_inconclusive=False,repaired=False)",
         """events = [dict(event='settings',audit_policy='gate'),dict(event='winner_audit',status='ok'),
          dict(event='winner_audit',status='bad'),dict(event='post_audit_repair'),dict(event='caller_inconclusive')]
assert policy_metrics(events) == dict(audit_policy='gate',winner_audit='ok',caller_inconclusive=True,repaired=True)"""),
    Case("mlx", "context_metrics", "telemetry",
         "Implement context_metrics for schema 2 (else {}). Copy prompt_tokens and cached_tokens "
         "only if prompt_complete and cache_complete respectively (else None), copy completion_complete. "
         "Count inference_calls from inference events, inference_failures from their false ok, "
         "context_overflows from their optional overflow and reduced_sections from their sections "
         "with reduction != 'none'. Count context_rejections for reason context_exhausted, "
         "checkpoints for checkpoint, repair_starts for repair_started, repair_stops for recovery_stop, "
         "repair_attempts for attempt and repair_successes for passed attempt_result (last two require attempt > 1).",
         """assert context_metrics({}) == {}
assert context_metrics(dict(schema=2,events=[],prompt_complete=False,cache_complete=False,completion_complete=True))['inference_calls'] == 0""",
         """events = [dict(event='inference',ok=False,overflow=True,sections=[dict(reduction='none'),dict(reduction='cut')]),
          dict(event='attempt',attempt=1),dict(event='attempt',attempt=2),dict(event='attempt_result',attempt=2,passed=True),
          dict(event='recovery_stop',reason='context_exhausted'),dict(event='checkpoint')]
r = context_metrics(dict(schema=2,events=events,prompt_tokens=40,prompt_complete=True,cache_complete=False,completion_complete=False))
assert r == dict(prompt_tokens=40,cached_tokens=None,completion_complete=False,inference_calls=1,reduced_sections=1,
                 context_rejections=1,checkpoints=1,repair_starts=0,repair_stops=1,repair_successes=1,repair_attempts=1,
                 context_overflows=1,inference_failures=1)"""),
]

# Known incomplete solutions that should pass the visible example only.
MUTATIONS = {
    "vote": ("sorted(set(support))", "sorted(support)"),
    "expand": ('if mode == "requires_current":', 'if mode:'),
    "expected": ("3 * a + b", "a + b"),
    "verify": ("len(source) > 4096", "False"),
    "fields": ('raw["stop"] != "stop"', 'False'),
    "parse_question": ("if times != [str(t)] and (times or t):", "if False:"),
    "state": ("< end:", "<= end:"),
    "parse_event": ("start >= end", "False"),
    "strip_thinking": ("while open_tag in out:", "if open_tag in out:"),
    "extract_code_block": ('f"```{lang}", "```c++", "```rs"', '"```rs", "```c++", f"```{lang}"'),
    "policy_metrics": ('e["event"] == "post_audit_repair"', 'False'),
    "context_metrics": ('e["event"] == "attempt" and e["attempt"] > 1', 'e["event"] == "attempt"'),
}

# Supplemental review only. These were written after the trial began. They
# never enter the frozen suite, the model's context or its solve count.
PROBES = {
    "vote": """assert vote(True,0,0,(x for x in [0,-1,0]), a=0, b=None) == dict(
    holds=True, observed=0, threshold=0, supporting_seqs=[-1,0], a=0, b=None)""",
    "expand": """m = 'requires_current'
x, y = ('x','v',1), ('y','v',1)
edges = [('join','left',m),('join','right',m)]
nodes = [('right',*x), ('left',*y), ('solo',*x)]
assert expand(edges,nodes) == dict(left=[y],right=[x],join=[x,y],solo=[x])
reject(expand,edges,nodes+[('left','x','v2',1)])
reject(expand,[('self','self','pinned')],[])""",
    "expected": r"""assert expected(dict(role='plan',order=[])) == 'def plan():\n    return ()\n'
assert expected(dict(role='review',formulas=[[2,0]])) == 'def review():\n    return (6,)\n'
assert expected(dict(role='other',formula=[-1,2])) == 'def quote(x):\n    return x * -1 + 2\n'""",
    "verify": r"""s = dict(role='quote',formula=[1,2])
assert verify(s, expected(s).ljust(4096)) is True
assert verify(s, '\ud800') is False
assert verify(s, 'x = 1\x00') is False""",
    "fields": """assert fields(dict(stop='stop',text='Al  route   R2'),'Al!') == ('Al','route',['R2'])
for t in ['Al1 route R2','Al route ï','Al route 1 2 3 4']:
    reject(fields,dict(stop='stop',text=t),'Al Al1')
reject(fields,dict(stop='stop',text='Al route R2'),'Alice')""",
    "parse_question": """r = dict(stop='stop',text='Ada copy 12')
assert parse_question(r,'Ada at time 12?') == ['Ada','copy',12]
for q in ['Ada at time 012','Ada at time 12x','Ada at time 12 at time 9']:
    reject(parse_question,r,q)""",
    "state": """events = [['a','k','u',2,6,'set',0],['a','k','-',3,4,'withdraw',9],
          ['b','k','-',2,5,'withdraw',1],['a','k','-',4,5,'withdraw',1]]
assert [state(events,['a','k',t]) for t in range(1,7)] == [{},{1:'u'},{1:'u'},{},{1:'u'},{}]""",
    "parse_event": """assert parse_event(dict(stop='stop',text='Al distance 12'),'Al 12',[]) == [
    'Al','distance','12',0,99,'set',0]
reject(parse_event,dict(stop='stop',text='Al color red 2 4'),'Al red 2',[])
reject(parse_event,dict(stop='stop',text='Al withdraw 1'),'Al withdraws 1',
       [['Bo','status','red',0,99,'set',0]])""",
    "strip_thinking": """assert strip_thinking('  a<think></think>b<thought>1</thought>c<think>2') == 'abc'""",
    "extract_code_block": r"""assert extract_code_block('```\n a \n```','java') == 'a'
assert extract_code_block('```rs\nx\n```\n```c++\ny\n```','py') == 'y'""",
    "policy_metrics": """events = [dict(event='settings'),dict(event='settings',audit_policy='gate'),
          dict(event='winner_audit',status='ok'),dict(event='winner_audit',status='bad')]
assert policy_metrics(events) == dict(audit_policy=None,winner_audit='ok',caller_inconclusive=False,repaired=False)""",
    "context_metrics": """events = [dict(event='inference',ok=True,sections=[]),dict(event='repair_started'),
          dict(event='attempt_result',attempt=1,passed=True),dict(event='attempt_result',attempt=2,passed=False)]
r = context_metrics(dict(schema=2,events=events,prompt_complete=False,cache_complete=True,
                         cached_tokens=8,completion_complete=True))
assert r['cached_tokens'] == 8 and r['prompt_tokens'] is None
assert r['repair_starts'] == 1 and r['repair_successes'] == r['inference_failures'] == 0""",
}
