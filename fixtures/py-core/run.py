import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent / "src"))

from sample import sub
from sample.core import callbacks, test_launch

if __name__ == "__main__":
    sub.bridge.start("ok")
    callbacks()
    test_launch()
    from sample.wave import exercise

    exercise()
