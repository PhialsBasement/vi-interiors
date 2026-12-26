"""Build an add-on pack that places stock models, each at any position, rotation and size.

LAYOUT.json: [{"model": name, "position": [x, y, z], "rotation": [x, y, z, w], "scale": [width and depth, height]}]
An item can have "stretch": [x, y, z] in place of "scale": it then uses a copy of the model made at that size, which
stays solid (solid_copy.py). The copies and their definitions are archives of their own in the pack.
Rotations are world rotations. The game scales a model's x and y together, and its z on its own. A plain model is
scaled only with the flag that every scaled one in the stock maps has, and is then not solid (seen in game).

The map file is a small stock one with its entity list replaced: such a file is three blocks, the map, its entities
and the pointers to them.

usage: build_layout_pack.py NEW LAYOUT.json MODELS.tsv MEMBERS.tsv OUT      writes OUT/pack/NEW
       MODELS.tsv: from tools/mapdump; MEMBERS.tsv: name, resource version and path of every stock file
"""
from collections import namedtuple
import itertools
import json
import math
import struct
import sys

import build_interior_pack as pack
import rpf9_fs
from pres_decode import BLOCK_DEF, BLOCKS_PTR, ParsedResource, VIRTUAL_BASE
from rpf9_namehash import name_hash
from rpf9_rename import joaat
import solid_copy
import wall_paper

TEMPLATE = 'levels/levels/americas/map/environment/island_01/city/virginia_keys/vk_metadata/#4e67d114f7fe7ad6'
ENTITY_BLOCK, POINTER_BLOCK = 2, 3                    # 1-based, as references number them; the map itself is 1
REFERENCE_OFFSET_SHIFT = 20
ENTITY_TYPE = 0xCE501483
ID, ROTATION, MODEL, POSITION, MODEL_JOAAT = 0x1B60404D, 0x77DD4010, 0xC8A7B90A, 0x01166164, 0xA023A02C
SCALE_XY, SCALE_Z, LIGHT_A, LIGHT_B = 0x9CA32637, 0x10FB7C42, 0x0DC5F270, 0x540CA436
FLAGS, SCALED_FLAG = 0x67D26872, 1 << 2
UNKNOWN_NAME = '?'
FULL_LIGHT = 255                                      # the template's own values are baked for its place
STREAM_MARGIN = 120.0                                 # metres round the entities at which the file loads
UNIT_TOLERANCE = 1e-3
MAX_ENTITIES = 0xFFFF                                 # the list's count is 16 bits


TYPES_TEMPLATE = 'levels/levels/americas/map/environment/island_01/city/port/po_metadata/#2db1deac9d180d78'
TYPES_POINTER_BLOCK, TYPES_MODEL_BLOCK = 2, 3
TYPES_LIST = 'Archetypes'
MODEL_VERSION, TYPES_VERSION = '2', '74'
MODEL_TYPE = 0x82D6FC83
MODEL_NAME, UNIQUE_IDS, EXTENSIONS = 0x8BFB6095, (0x9A7B6E6D, 0x1B60404D), 0xF17E7F28
BOX_MIN, BOX_MAX, CENTRE, RADIUS = 0xD9EF8236, 0xE78AA618, 0xD61872FF, 0x82E8C5DE
NO_STRETCH, NO_SCALE = [1, 1, 1], [1, 1]
AXES = ((1, 0, 0), (0, 1, 0), (0, 0, 1))
EMPTY_LIST = 12                                       # bytes of a list: reference, count, room


def read_layout(path):
    with open(path) as f:
        return checked_items(json.load(f))


def checked_items(layout):
    if not 1 <= len(layout) <= MAX_ENTITIES:
        raise ValueError('the layout places %d models' % len(layout))
    for i, item in enumerate(layout):
        if 'stretch' in item and 'scale' in item:
            raise ValueError('item %d: give it a scale or a stretch, not both' % i)
        item.setdefault('scale', NO_SCALE)
        item.setdefault('stretch', NO_STRETCH)
        fields = [item[k] for k in ('position', 'rotation', 'scale', 'stretch')]
        if [len(f) for f in fields] != [3, 4, 2, 3] or not all(math.isfinite(v) for f in fields for v in f):
            raise ValueError('item %d: bad position, rotation, scale or stretch' % i)
        if abs(math.hypot(*item['rotation']) - 1) > UNIT_TOLERANCE or min(item['scale'] + item['stretch']) <= 0:
            raise ValueError('item %d: the rotation is no unit quaternion, or the size is not positive' % i)
    return layout


# paper: the model whose look a wall gets, or None; place and rotation: where a papered one stands, as far as its paper shows it
Copy = namedtuple('Copy', 'model stretch paper place rotation', defaults=(None, None, None))
Model = namedtuple('Model', 'low high regional masters definition source')


def read_models(path, wanted):
    """{model name: Model}: its box, the 32-bit names of the regional files and master lists that define it, and the
    64-bit name of one regional file. source: a file to copy its definition from, a master list if there is no other.

    Stock maps load a regional file (its name is unknown, "?") for each model that has one, and a master list beside
    it; some master lists do not work alone."""
    models = {}
    with open(path) as f:
        for line in f:
            name, _, rest = line.partition('\t')
            if name not in wanted:
                continue
            fields = rest.rstrip('\n').split('\t')
            box = [float(v) for v in fields[4:10]]
            is_regional = fields[12] == UNKNOWN_NAME
            source = '#' + fields[10] if is_regional else fields[12]
            model = models.setdefault(name, Model(box[:3], box[3:], [], [], fields[10] if is_regional else None, source))
            (model.regional if is_regional else model.masters).append(int(fields[11], 16))
            if is_regional and model.definition is None:
                models[name] = model._replace(definition=fields[10], source=source)
    if wanted - set(models):
        raise ValueError('unknown models: %s' % ', '.join(sorted(wanted - set(models))))
    return models


def rotated(q, v):
    x, y, z, w = q
    t = [2 * (y * v[2] - z * v[1]), 2 * (z * v[0] - x * v[2]), 2 * (x * v[1] - y * v[0])]
    return [v[0] + w * t[0] + y * t[2] - z * t[1], v[1] + w * t[1] + z * t[0] - x * t[2],
            v[2] + w * t[2] + x * t[1] - y * t[0]]


def corners(item, models):
    """The world corners of a placed model's box."""
    model = models[item['model']]
    scale = (item['scale'][0], item['scale'][0], item['scale'][1])
    size = [a * b for a, b in zip(scale, item['stretch'])]
    for corner in itertools.product(*zip(model.low, model.high)):
        turned = rotated(item['rotation'], [c * s for c, s in zip(corner, size)])
        yield [p + t for p, t in zip(item['position'], turned)]


def archetype_files(layout, models):
    """Archetype files that together define every model."""
    chosen = []
    for item in layout:
        model = models[item['model']]
        for files in (model.regional, model.masters):
            if files and not set(files) & set(chosen):
                chosen.append(files[0])
    return chosen


def is_copied(item):
    """Whether an item needs a model of our own."""
    return item['stretch'] != NO_STRETCH or 'paper' in item


def copy_for(item):
    if 'paper' not in item:
        return Copy(item['model'], tuple(item['stretch']))
    place = tuple(round(v % wall_paper.FLAT_TILE, 3) for v in item.get('paper_at', item['position']))
    return Copy(item['model'], tuple(item['stretch']), item['paper'], place, tuple(item['rotation']))


def copies_of(new, layout):
    """{Copy: name of the solid copy} for every stretched or papered item."""
    wanted = dict.fromkeys(copy_for(item) for item in layout if is_copied(item))
    return {key: '%s_solid%d' % (new, i) for i, key in enumerate(wanted)}


def read_members(path, wanted):
    """{(name, version): path} of the wanted stock files."""
    found = {}
    with open(path) as f:
        for line in f:
            name, version, member_path = line.rstrip('\n').split('\t')
            if (name, version) in wanted:
                found.setdefault((name, version), member_path)
    if wanted - set(found):
        raise ValueError('no stock file for %s' % sorted(wanted - set(found)))
    return found


def field_offsets(definition):
    return dict(struct.unpack_from('<II', member) for member in definition['members'])


def model_archives(browser, copies, paths):
    """One archive per stock archive the copied models come from, holding the copies."""
    sources = {}
    for copy, name in copies.items():
        folder, _, _ = paths[copy.model, MODEL_VERSION].rpartition('/')
        sources.setdefault(folder, []).append((copy, name))
    archives = []
    for folder, wanted in sources.items():
        members = []
        for copy, name in wanted:
            table, member = copied_model(browser, folder, copy.model, name, lambda data, system_size, copy=copy:
                                         solid_copy.stretched(data, system_size, copy.stretch))
            members.append(papered_member(browser, member, table, copy, paths[copy.paper, MODEL_VERSION]) if copy.paper else member)
        archives.append(pack.archive(table, members))
    return archives


def papered_member(browser, member, table, copy, donor_path):
    """The copy with the look of the donor, whose texture files are added to its own."""
    donor, donor_size = pack.read_content(browser, donor_path)
    folder, _, donor_name = donor_path.rpartition('/')
    donor_table, row = pack.stock_row(browser, folder, name_hash(donor_name), pack.MODEL_SHADERS)
    form, own = pack.LISTS[pack.MODEL_TEXTURES], member.lists.get(pack.MODEL_TEXTURES, b'')
    other = pack.list_bytes(donor_table, row, pack.column_index(donor_table, pack.MODEL_TEXTURES))
    files = [struct.pack('<I', v) for v in dict.fromkeys(struct.unpack('<%dI' % ((len(own) + len(other)) // 4), own + other)) if v]
    values, column = list(member.values), pack.column_index(table, pack.MODEL_TEXTURES)
    value = bytearray(values[column])
    struct.pack_into(form.count_format, value, form.count_at, len(files))
    values[column] = bytes(value)
    content = wall_paper.papered(member.content, member.system_size, donor, donor_size, copy.place,
                                 [rotated(copy.rotation, axis) for axis in AXES])
    return pack.with_content(member, content)._replace(values=values, lists={**member.lists, pack.MODEL_TEXTURES: b''.join(files)})


def copied_model(browser, folder, model, name, change):
    """(the stock archive's table, an archive member): the model under a new name; change: (bytes, system size) to bytes."""
    node = browser.resolve('%s/%s' % (folder, model))
    system_size = node.entry.system_size
    content = change(node.archive.read(node.entry), system_size)
    table, row = pack.stock_row(browser, folder, name_hash(model), pack.MODEL_SHADERS)
    return table, pack.member(table, row, name, content, system_size, [(name_hash(model), name_hash(name))])


def stock_definition(browser, path, model):
    """(record, field offsets, whether it has extensions) of a model's definition in a stock file."""
    content, system_size = pack.read_content(browser, path)
    resource = ParsedResource(content, system_size=system_size)
    definition = resource.structs[MODEL_TYPE]
    offsets, size = field_offsets(definition), definition['size']
    starts = [at for block in resource.blocks if block['type'] == MODEL_TYPE
              for at in range(block['pos'], block['pos'] + block['size'], size)]
    start = next(at for at in starts if content[at + offsets[MODEL_NAME]:][:8] == name_hash(model))
    record = content[start:start + size]
    return record, offsets, struct.unpack_from('<QH', record, offsets[EXTENSIONS])[1] > 0


def definition_record(browser, path, model, stretch, name, drop_extensions=False):
    """The stock definition of a model, changed to define its copy."""
    record, offsets, extended = stock_definition(browser, path, model)
    if extended and not drop_extensions:
        raise ValueError('%s has extensions, which a copy cannot have yet' % model)
    out = bytearray(pack.replaced(record, [(name_hash(model), name_hash(name)),
                                           (struct.pack('<I', joaat(model)), struct.pack('<I', joaat(name)))]))
    for field in UNIQUE_IDS:
        out[offsets[field]:offsets[field] + 8] = name_hash(name + '/definition')
    out[offsets[EXTENSIONS]:offsets[EXTENSIONS] + EMPTY_LIST] = bytes(EMPTY_LIST)
    box = []
    for field in (BOX_MIN, BOX_MAX, CENTRE):
        box.append([v * f for v, f in zip(struct.unpack_from('<3f', record, offsets[field]), stretch)])
        struct.pack_into('<3f', out, offsets[field], *box[-1])
    struct.pack_into('<f', out, offsets[RADIUS], math.dist(box[0], box[1]) / 2)
    return bytes(out)


def copy_definitions(browser, copies, models, paths):
    return [definition_record(browser, paths[models[copy.model].source, TYPES_VERSION], copy.model, copy.stretch, name)
            for copy, name in copies.items()]


def types_archive(browser, new, copies, models, paths):
    """The archive of the file that defines the copies."""
    archive_path, template_name = pack.split_donor(TYPES_TEMPLATE)
    content, _, system_size = pack.read_map(browser, TYPES_TEMPLATE)
    records = copy_definitions(browser, copies, models, paths)
    made = with_records(content, system_size, TYPES_LIST, (TYPES_POINTER_BLOCK, TYPES_MODEL_BLOCK), MODEL_TYPE, records)
    table, row = pack.stock_row(browser, archive_path, template_name, pack.JOAAT_COLUMN)
    pairs = [(template_name, name_hash(types_name(new)))]
    return pack.archive(table, [pack.member(table, row, types_name(new), made, len(made), pairs)])


def types_name(new):
    return new + '_types'


def entity_id(new, index):
    return name_hash('%s/entity%d' % (new, index))


def entity_record(template, offsets, new, index, item):
    out = bytearray(template)
    x, y, z, w = item['rotation']

    def put(field, layout, *values):
        struct.pack_into(layout, out, offsets[field], *values)

    put(ID, '8s', entity_id(new, index))
    put(MODEL, '8s', name_hash(item['model']))
    put(MODEL_JOAAT, '<I', joaat(item['model']))
    put(POSITION, '<3f', *item['position'])
    put(ROTATION, '<4f', -x, -y, -z, w)               # entities store the inverse rotation
    put(SCALE_XY, '<f', item['scale'][0])
    put(SCALE_Z, '<f', item['scale'][1])
    if item['scale'] != NO_SCALE:
        put(FLAGS, '<I', struct.unpack_from('<I', template, offsets[FLAGS])[0] | SCALED_FLAG)
    put(LIGHT_A, 'B', FULL_LIGHT)
    put(LIGHT_B, 'B', FULL_LIGHT)
    return bytes(out)


def crossing_blocks(resource, size):
    """The blocks of a resource that lie across its last whole page. The game loads whole pages in one piece and what is left
    after them somewhere else, so such a block would lose its end. No stock file has one."""
    tail = size // pack.PAGE * pack.PAGE
    return [block for block in resource.blocks if 0 < block['pos'] < tail < block['pos'] + block['size']]


# In a file's header: how much of it the game keeps after loading, in 4 KiB pages, 0 for all. It gives the memory of the rest away.
USED_PAGES = 0x4E


class BlockWriter:
    """Adds data to the blocks of a parsed resource. A changed block moves to the file's end."""

    def __init__(self, content, system_size):
        self.content = bytearray(content)
        self.resource = ParsedResource(content, system_size=system_size)
        self.changed = {}

    def block_of(self, block_type):
        """1-based number of the first block of a type."""
        return next(i for i, block in enumerate(self.resource.blocks, 1) if block['type'] == block_type)

    def clear(self, number):
        self.changed[number] = bytearray()

    def add(self, number, data):
        """Reference to data, appended to the block."""
        if number not in self.changed:
            block = self.resource.blocks[number - 1]
            self.changed[number] = bytearray(self.content[block['pos']:block['pos'] + block['size']])
        block = self.changed[number]
        reference = number | len(block) << REFERENCE_OFFSET_SHIFT
        block += data
        return reference

    def overwrite(self, number, index, record):
        """Reference to record, put in the place of the block's record of that index."""
        block, at = self.resource.blocks[number - 1], index * len(record)
        if at + len(record) > block['size'] or number in self.changed:
            raise ValueError('block %d has no place for record %d' % (number, index))
        self.content[block['pos'] + at:block['pos'] + at + len(record)] = record
        return number | at << REFERENCE_OFFSET_SHIFT

    def put_all(self, number, records):
        """References to the records, one after the other: in the places of the block's own if they fit there."""
        if sum(map(len, records)) <= self.resource.blocks[number - 1]['size']:
            return [self.overwrite(number, index, record) for index, record in enumerate(records)]
        self.clear(number)
        return [self.add(number, record) for record in records]

    def add_pointers(self, number, references):
        return self.add(number, struct.pack('<%dQ' % len(references), *references))

    def finish(self, root_lists):
        """The new file; root_lists: {field of the root: (reference, count)}."""
        out = bytearray(self.content)
        table = struct.unpack_from('<Q', self.content, BLOCKS_PTR)[0] - VIRTUAL_BASE
        for number, data in self.changed.items():
            struct.pack_into('<IQ', out, table + (number - 1) * BLOCK_DEF + 4, len(data), VIRTUAL_BASE + len(out))
            out += data + bytes(pack.align(len(data)) - len(data))
        if len(out) > pack.PAGE:
            out += bytes(-len(out) % pack.PAGE)               # a tail would be a second piece, which the file may have no room to note
        struct.pack_into('<H', out, USED_PAGES, 0)
        root = self.resource.root_block()
        offsets = field_offsets(self.resource.structs[root['type']])
        for field, (reference, count) in root_lists.items():
            struct.pack_into('<QHH', out, root['pos'] + offsets[field_hash(field)], reference, count, count)
        return bytes(out)


def with_records(content, system_size, list_field, block_numbers, record_type, records):
    """content with the list in its root replaced. block_numbers: of the list's pointers and of its records."""
    pointer_block, record_block = block_numbers
    writer = BlockWriter(content, system_size)
    size = writer.resource.structs[record_type]['size']
    if writer.resource.blocks[record_block - 1]['type'] != record_type or {len(r) for r in records} != {size}:
        raise ValueError('the template file or a record is not the expected one')
    writer.clear(record_block)
    writer.clear(pointer_block)
    references = [writer.add(record_block, record) for record in records]
    pointers = writer.add_pointers(pointer_block, references)
    return writer.finish({list_field: (pointers, len(records))})


def field_hash(name):
    return int(name, 16) if name.startswith('0x') else joaat(name)


def with_entities(content, system_size, new, layout):
    resource = ParsedResource(content, system_size=system_size)
    definition = resource.structs[ENTITY_TYPE]
    first = resource.blocks[ENTITY_BLOCK - 1]['pos']
    template = content[first:first + definition['size']]
    records = [entity_record(template, field_offsets(definition), new, i, item) for i, item in enumerate(layout)]
    return with_records(content, system_size, pack.ENTITIES, (POINTER_BLOCK, ENTITY_BLOCK), ENTITY_TYPE, records)


def placed_items(layout, copies):
    """The items with the solid copies in place of the models they were made from."""
    return [{**item, 'model': copies.get(copy_for(item), item['model'])} for item in layout]


def stock_types(layout, models):
    return archetype_files([item for item in layout if not is_copied(item)], models)


def map_file_archive(browser, new, layout, models, copies):
    """The archive of the map file that places everything."""
    archive_path, template_name = pack.split_donor(TEMPLATE)
    content, tree, system_size = pack.read_map(browser, TEMPLATE)
    points = [corner for item in layout for corner in corners(item, models)]
    low, high = [min(axis) for axis in zip(*points)], [max(axis) for axis in zip(*points)]
    boxes = ([v - STREAM_MARGIN for v in low], [v + STREAM_MARGIN for v in high], low, high)
    pairs = [(template_name, name_hash(new)), (struct.pack('<I', int(tree['name'], 16)), struct.pack('<I', joaat(new)))]
    for field, box in zip(pack.BOXES, boxes):
        at = pack.find_vector(content, tree[field][:3])
        pairs += [(content[at + 4 * axis:at + 4 * axis + 4], struct.pack('<f', box[axis])) for axis in range(3)]
    made = with_entities(pack.replaced(content, pairs), system_size, new, placed_items(layout, copies))
    table, row = pack.stock_row(browser, archive_path, template_name)
    return pack.archive(table, [pack.member(table, row, new, made, len(made), pairs,
                                            stock_types(layout, models) + ([joaat(types_name(new))] if copies else []))])


def copy_paths(copies, models, members_path, defined=()):
    """The stock files the solid copies are made from, and those that define the models of defined."""
    wanted = {(name, MODEL_VERSION) for copy in copies for name in (copy.model, copy.paper) if name}
    wanted |= {(models[model].source, TYPES_VERSION) for model in {*defined, *(copy.model for copy in copies)}}
    return read_members(members_path, wanted)


def copy_archives(browser, new, copies, paths):
    """{file name: archive} of the solid copies."""
    return {'%s_models%d.rpf' % (new, i): data for i, data in enumerate(model_archives(browser, copies, paths))}


def build(browser, new, layout, models, members_path):
    """{file name: archive}; what a file needs is mounted before it."""
    copies = copies_of(new, layout)
    paths = copy_paths(copies, models, members_path)
    archives = copy_archives(browser, new, copies, paths)
    if copies:
        archives[types_name(new) + '.rpf'] = types_archive(browser, new, copies, models, paths)
    archives[pack.map_archive_name(new)] = map_file_archive(browser, new, layout, models, copies)
    return archives


def main(new, layout_path, models_path, members_path, out):
    layout = read_layout(layout_path)
    models = read_models(models_path, {item['model'] for item in layout})
    pack.write_pack(new, build(rpf9_fs.Browser(), new, layout, models, members_path), out)


if __name__ == '__main__':
    if len(sys.argv) != 6:
        raise SystemExit(__doc__)
    main(*sys.argv[1:6])
