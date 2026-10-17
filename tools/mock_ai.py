"""Servidor simulado compatível com OpenAI (transcrição + chat) para testes do Wisper."""
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _send(self, obj, code=200):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path.endswith("/audio/transcriptions"):
            ok = b"RIFF" in data and b'name="model"' in data and b'name="language"' in data
            prompt = b"PickForge" in data
            sys.stderr.write(f"ASR: multipart ok={ok} wav={b'WAVE' in data} prompt_tem_dicionario={prompt}\n")
            self._send({"text": "hum então tipo vamos fazer a reunião amanhã não quer dizer sexta"})
        elif self.path.endswith("/chat/completions"):
            req = json.loads(data)
            roles = [m["role"] for m in req["messages"]]
            user = req["messages"][-1]["content"]
            sel = user.split("<selection>")[-1].split("</selection>")[0].strip() if "<selection>" in user else None
            sys.stderr.write(f"LLM: model={req['model']} roles={roles} contexto_slack={'slack' in user} "
                             f"dicionario={'PickForge' in user} comando={'<instruction>' in user} selecao={sel!r}\n")
            self._send({"choices": [{"message": {"role": "assistant", "content": "vamos fazer a reunião na sexta"}}]})
        else:
            self._send({"error": {"message": "not found"}}, 404)

HTTPServer(("127.0.0.1", 8765), H).serve_forever()
