# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Official ``a2a-sdk`` peer whose executor stores the task, starts work, and
then raises ``InvalidParamsError``.

The SDK returns that error to the caller under its A2A code although the
task exists: what a third-party peer answers when its executor fails after
accepting work. The client's delegation tests run against it (decision D-1,
``crates/a2a-protocol-client/tests/delegation_journal/third_party_peer.rs``).

Run: ``PORT=9311 python itk/interop/python_refusing_peer.py`` with the
requirements pinned in ``.github/requirements/a2a-sdk-peer.txt``.
"""

import os

import httpx
import uvicorn
from starlette.applications import Starlette

from a2a.helpers.proto_helpers import new_task
from a2a.server.agent_execution import AgentExecutor, RequestContext
from a2a.server.events import EventQueue
from a2a.server.request_handlers import DefaultRequestHandlerV2
from a2a.server.routes import create_jsonrpc_routes
from a2a.server.routes.agent_card_routes import create_agent_card_routes
from a2a.server.routes.rest_routes import create_rest_routes
from a2a.server.tasks import (
    BasePushNotificationSender,
    InMemoryPushNotificationConfigStore,
    InMemoryTaskStore,
    TaskUpdater,
)
from a2a.types import (
    AgentCapabilities,
    AgentCard,
    AgentInterface,
    AgentSkill,
    TaskState,
)
from a2a.utils.errors import InvalidParamsError

PORT = int(os.environ.get("PORT", "9311"))
BASE_URL = f"http://127.0.0.1:{PORT}"


class RefusesAfterAccept(AgentExecutor):
    """Stores the task, starts work, then refuses with an A2A error."""

    async def execute(self, context: RequestContext, event_queue: EventQueue) -> None:
        if context.current_task is None:
            await event_queue.enqueue_event(
                new_task(
                    task_id=context.task_id,
                    context_id=context.context_id,
                    state=TaskState.TASK_STATE_SUBMITTED,
                    history=[context.message] if context.message else None,
                )
            )
        await TaskUpdater(event_queue, context.task_id, context.context_id).start_work()
        raise InvalidParamsError(message="refused after the task was stored")

    async def cancel(self, context: RequestContext, event_queue: EventQueue) -> None:
        updater = TaskUpdater(event_queue, context.task_id, context.context_id)
        await updater.cancel()


def build_app() -> Starlette:
    card = AgentCard(
        name="official-python-refusing-peer",
        description="Official a2a-sdk peer that refuses after storing a task",
        version="1.0.0",
        capabilities=AgentCapabilities(streaming=True, push_notifications=True),
        default_input_modes=["text/plain"],
        default_output_modes=["text/plain"],
        skills=[
            AgentSkill(
                id="refuse",
                name="Refuse",
                description="Stores a task and then raises InvalidParamsError",
                tags=["test"],
            )
        ],
        supported_interfaces=[
            AgentInterface(
                url=BASE_URL,
                protocol_binding="JSONRPC",
                protocol_version="1.0",
            ),
            AgentInterface(
                url=BASE_URL,
                protocol_binding="HTTP+JSON",
                protocol_version="1.0",
            ),
        ],
    )
    push_store = InMemoryPushNotificationConfigStore()
    handler = DefaultRequestHandlerV2(
        agent_executor=RefusesAfterAccept(),
        task_store=InMemoryTaskStore(),
        agent_card=card,
        push_config_store=push_store,
        push_sender=BasePushNotificationSender(
            httpx_client=httpx.AsyncClient(), config_store=push_store
        ),
    )
    routes = (
        create_agent_card_routes(card)
        + create_jsonrpc_routes(handler, rpc_url="/")
        + create_rest_routes(handler)
    )
    return Starlette(routes=routes)


if __name__ == "__main__":
    uvicorn.run(build_app(), host="127.0.0.1", port=PORT, log_level="warning")
