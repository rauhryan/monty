"""The host supplies the operations and inputs declared in host.pyi."""
# ruff: noqa: F821

import asyncio
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from typing import AsyncIterator


async def place_order(order: str, save_failure: bool) -> list[str]:
    acquired: set[str] = set()
    events: list[str] = []

    async def reserve() -> None:
        await reserve_inventory(order)
        acquired.add('inventory')

    async def authorize() -> None:
        await authorize_payment(order)
        acquired.add('payment')

    async def compensate() -> None:
        try:
            if 'payment' in acquired:
                await void_payment(order)
        except RuntimeError as error:
            if not save_failure:
                raise
            events.append(f'saved:{error}')
        finally:
            if 'inventory' in acquired:
                await release_inventory(order)
                events.append('released')

    @asynccontextmanager
    async def resources() -> AsyncIterator[None]:
        try:
            yield
        finally:
            try:
                if undo:
                    await compensate()
            finally:
                await close_order(order)

    undo = True
    try:
        async with resources():
            async with asyncio.TaskGroup() as group:
                group.create_task(reserve())
                group.create_task(authorize())

            # Once commit starts, reverse only a confirmed abort.
            undo = False
            try:
                receipt = await commit(order)
            except asyncio.CancelledError:
                # A missing receipt says nothing about the external transaction.
                outcome = await lookup_commit(order)
                events.append(f'lookup:{outcome}')
                undo = outcome == 'aborted'
                if outcome == 'unknown':
                    await request_review(order)
                raise

            if receipt == 'declined':
                undo = True
                raise ValueError('commit declined')
            events.append(f'receipt:{receipt}')
            await notify(order)
    except asyncio.CancelledError as stopped:
        events.append(f'cancel:{stopped}')
    return events


asyncio.run(place_order(order_id, save_failure))
