import click
from fastapi import FastAPI
import tkinter as tk
from tkinter import ttk
from PySide6.QtWidgets import QPushButton
from ctypes import CDLL as load
import extension as ext
from extension.api import Counter
import extension.api
from sample.core import helper

app = FastAPI()
group = click.Group()
@click.command()
def cli():
    helper()

@group.command("refresh")
def refresh():
    helper()

@app.post("/refresh")
async def route():
    return helper()

def register():
    root = tk.Tk()
    tk.Button(root, text="Run", command=helper).bind("<Return>", helper)
    ttk.Button(root, text="Native", command=ext.callback)
    button = QPushButton()
    button.clicked.connect(helper)

def native():
    lib = load("sample")
    lib.c_step()
    ext.reset()
    counter = Counter()
    counter.bump()
    extension.api.reset()

from .cycle_a import missing

def unresolved():
    missing()

from . import _native

def native_package():
    _native.step()
