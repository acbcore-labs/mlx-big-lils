"""Exercise the installed MLX text parser without a server, model or inference."""
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from mlx_lm import server
from swarm_server import code_generator


def decode(ctx, text):
    state = ctx.text_sm.make_state(ctx.initial_state)
    parts = []
    for char in text:
        state, chunks = server.TextStateMachine.split(state, char)
        parts.extend(chunk for name, chunk in chunks if name == "normal")
    return "".join(parts)


class Transport(unittest.TestCase):
    def test_deadline_preserves_last_delivered_token_and_marks_truncation(self):
        from swarm_server import bounded_response
        from unittest.mock import Mock
        ctx, marker = Mock(), Mock()
        chunks = [SimpleNamespace(finish_reason=None, token=i) for i in range(4)]
        with patch("swarm_server.time.monotonic", side_effect=[1, 2, 3]):
            result = list(bounded_response(ctx, iter(chunks), 2, marker))
        self.assertEqual([c.token for c in result], [0, 1])
        self.assertEqual(result[-1].finish_reason, "length")
        ctx.stop.assert_called_once()
        marker.write_text.assert_called_once()


    def test_only_non_thinking_plain_chat_gets_a_private_machine(self):
        generator = code_generator(server)
        cached = server.TextStateMachine({
            "normal": [("<think>", "reasoning")], "reasoning": [("</think>", "normal")]})
        source = 'print("<think>text</think>")\nprint("<think>")\n'
        for think, tools, stops in [(False, [], []), (True, [], []), (None, [], []),
                                    (False, ["tool"], []), (False, [], ["stop"])]:
            args = SimpleNamespace(chat_template_kwargs={"enable_thinking": think}, stop_words=stops)
            request = SimpleNamespace(request_type="chat", tools=tools)
            ctx = SimpleNamespace(text_sm=cached, initial_state="normal")
            with patch.object(server.ResponseGenerator, "generate", return_value=(ctx, ())):
                object.__new__(generator).generate(request, args)
            if think is False and not tools and not stops:
                self.assertEqual(decode(ctx, source), source)
            else:
                self.assertIs(ctx.text_sm, cached)
                self.assertNotEqual(decode(ctx, source), source)


if __name__ == "__main__":
    unittest.main()
