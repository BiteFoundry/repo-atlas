from .wave_imports import *

__all__ = ["_leaf"]
known = 3

def _leaf():
    return 1

def __getattr__(name):
    if name == "dynamic":
        return 2
    raise AttributeError(name)
