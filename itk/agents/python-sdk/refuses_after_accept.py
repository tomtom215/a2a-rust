# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The official ``a2a-sdk`` echo agent (``agent.py``), whose executor stores
the task, starts work, and then raises ``InvalidParamsError``.

The SDK returns that error to the caller under its A2A code although the
task exists: what a third-party peer answers when its executor fails after
accepting work. The client's delegation tests run against it (decision D-1,
``crates/a2a-protocol-client/tests/delegation_journal/third_party_peer.rs``).

Run: ``PORT=9311 python refuses_after_accept.py`` with the environment of
``benches/requirements-cross-language.txt``.
"""

import uvicorn

import agent
from a2a.server.tasks import TaskUpdater
from a2a.utils.errors import InvalidParamsError


class RefusesAfterAccept(agent.EchoExecutor):
    """Stores the task, starts work, then refuses with an A2A error."""

    async def execute(self, context, event_queue) -> None:
        if context.current_task is None:
            await event_queue.enqueue_event(
                agent.new_task(
                    task_id=context.task_id,
                    context_id=context.context_id,
                    state=agent.TaskState.TASK_STATE_SUBMITTED,
                    history=[context.message] if context.message else None,
                )
            )
        await TaskUpdater(event_queue, context.task_id, context.context_id).start_work()
        raise InvalidParamsError(message="refused after the task was stored")


agent.EchoExecutor = RefusesAfterAccept

if __name__ == "__main__":
    uvicorn.run(agent.build_app(), host="127.0.0.1", port=agent.PORT, log_level="warning")
