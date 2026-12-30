"""Run the local MLX server with lossless text for non-thinking code requests.

In mlx_lm the template flag controls generation, but the HTTP handler still
splits decoded output using a tokenizer-wide reasoning state machine. Use a
fresh, request-local machine. Never modify the cached one shared by clients.
"""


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
            return ctx, response

    return CodeGenerator


if __name__ == "__main__":
    from mlx_lm import server

    server.ResponseGenerator = code_generator(server)
    server.main()
