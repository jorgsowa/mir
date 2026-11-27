---
title: AnalyzerError
code: MIR1515
description: mir crashed while analyzing a file.
sidebar:
  hidden: true
  order: 1515
---

mir hit an internal error while analyzing the bodies of this file. The run goes on with the other
files, but this file's own issues are missing. The message is the internal error.

This is a bug in mir, not in your code. Please report it with the message and, if you can, the
smallest file that reproduces it.

## How to fix

Upgrade mir. Until it's fixed, you can exclude the file in the config to silence the error.
