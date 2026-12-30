"""Run the local MLX server with lossless text for non-thinking code requests.

In mlx_lm the template flag controls generation, but the HTTP handler still
splits decoded output using a tokenizer-wide reasoning state machine. Use a
fresh, request-local machine. Never modify the cached one shared by clients.
"""


import json
import os
from pathlib import Path
import time


def bounded_response(ctx, response, deadline, marker):
    """Let MLX count delivered tokens and close the HTTP response before the client deadline."""
    for chunk in response:
        now = time.monotonic()
        if chunk.finish_reason is None and now >= deadline:
            ctx.stop()
            chunk.finish_reason = "length"
            marker.write_text(json.dumps(dict(deadline=deadline, stopped=now)))
            yield chunk
            return
        yield chunk


def code_generator(server):
    class CodeGenerator(server.ResponseGenerator):
        def generate(self, request, generation_args, progress_callback=None):
            ctx, response = super().generate(request, generation_args, progress_callback)
            options = generation_args.chat_template_kwargs or {}
            if (request.request_type == "chat" and not request.tools
                    and not generation_args.stop_words
                    and options.get("enable_thinking") is False):
                # mlx-swarm handles any leading reasoning itself. With no tool
                # calls or user stops, all other decoded text is source data.
                ctx.text_sm = server.TextStateMachine()
                ctx.initial_state = "normal"
            clock = os.environ.get("CAMPAIGN_DEADLINE_FILE")
            if clock:
                control = json.loads(Path(clock).read_bytes())
                response = bounded_response(ctx, response, control["deadline"], Path(control["marker"]))
            return ctx, response

    return CodeGenerator


if __name__ == "__main__":
    from mlx_lm import server

    server.ResponseGenerator = code_generator(server)
    server.main()
