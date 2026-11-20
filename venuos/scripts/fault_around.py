"""Replay bounded successful read-cache faults as hypothetical fault-around batches."""


def analyze(rows, metadata, begin, end):
    width, capacity, stored, dropped = metadata
    if width != 16 or capacity <= 0 or not 0 <= stored <= capacity or dropped < 0:
        raise ValueError('invalid fault-around metadata')
    if len(rows) != stored:
        raise ValueError(f'fault-around transport incomplete: expected {stored} rows, got {len(rows)}')
    if dropped:
        raise ValueError(f'fault-around buffer overflow: {stored} rows retained, {dropped} dropped')
    for stamp, space, mapping, address, page, missing, cached in rows:
        slot = (address // 4096) % width
        if (not begin <= stamp <= end or min(space, mapping) <= 0
                or address < 0 or address % 4096 or not 0 <= page < 2**32
                or not 0 < missing < 2**width or not 0 <= cached < 2**width
                or cached & ~missing or not cached & (1 << slot)):
            raise ValueError('invalid fault-around record')
    ordered = sorted(rows, key=lambda row: row[0])
    return dict(window_pages=width, capacity=capacity, recorded=stored, dropped=dropped,
                candidates=[replay(ordered, size) for size in (4, 8, 16)],
                rows=rows,
                interpretation='Hypothetical fault reductions in this trace. Cache validity, '
                'owner publication, retries, TLB work and workload changes need runtime validation. '
                'Unused extra pages include accesses after the observation window.')


def replay(rows, width):
    blocks = {}
    saved = 0
    batches = 0
    extra = 0
    useful = 0
    repeated = 0
    eligible = 0
    for _, space, mapping, address, page, missing, cached in rows:
        slot = (address // 4096) % 16
        mask = ((1 << width) - 1) << (slot // width * width)
        current = 1 << slot
        key = (space, mapping, address // (16 * 4096), page - slot)
        predicted, seen = blocks.get(key, (0, 0))
        # A second actual fault on a previously published page may reflect
        # invalidation. Discard prior predictions for this block conservatively.
        if seen & current:
            predicted, seen = 0, 0
            repeated += 1
        eligible += bool(cached & missing & mask & ~current)
        if predicted & current:
            saved += 1
            useful += 1
            predicted &= ~current
        else:
            batches += 1
            neighbours = cached & missing & mask & ~current & ~predicted & ~seen
            extra += neighbours.bit_count()
            predicted |= neighbours
        blocks[key] = (predicted, seen | current)
    return dict(pages=width, faults=len(rows), batches=batches, avoided_faults=saved,
                avoided_percent=round(100 * saved / len(rows), 3) if rows else 0,
                faults_with_cached_missing_neighbours=eligible,
                speculative_pages=extra, subsequently_faulted_pages=useful,
                speculative_use_percent=round(100 * useful / extra, 3) if extra else 0,
                repeated_fault_block_resets=repeated)
