"""跨模块共享的异常。"""

from __future__ import annotations


class JobCancelled(Exception):
    """任务被用户取消。识别/翻译循环在检查点抛出，任务层捕获后落盘收尾。"""
