import json
from pathlib import Path


def read(prefix, path):
    return prefix + path.read_text()


json.dumps(read(path=Path('/input.txt'), prefix='lines: '))
