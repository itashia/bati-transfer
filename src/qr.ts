const SIZE = 37;
const DATA_CODEWORDS = 108;
const ECC_CODEWORDS = 26;
const EXP = new Uint8Array(512);
const LOG = new Uint8Array(256);

let fieldValue = 1;
for (let index = 0; index < 255; index += 1) {
  EXP[index] = fieldValue;
  LOG[fieldValue] = index;
  fieldValue <<= 1;
  if (fieldValue & 0x100) fieldValue ^= 0x11d;
}
for (let index = 255; index < EXP.length; index += 1) EXP[index] = EXP[index - 255];

function multiply(left: number, right: number): number {
  return left === 0 || right === 0 ? 0 : EXP[LOG[left] + LOG[right]];
}

function correction(data: number[]): number[] {
  let generator = [1];
  for (let degree = 0; degree < ECC_CODEWORDS; degree += 1) {
    const next = new Array<number>(generator.length + 1).fill(0);
    for (let index = 0; index < generator.length; index += 1) {
      next[index] ^= generator[index];
      next[index + 1] ^= multiply(generator[index], EXP[degree]);
    }
    generator = next;
  }
  const remainder = [...data, ...new Array<number>(ECC_CODEWORDS).fill(0)];
  for (let index = 0; index < data.length; index += 1) {
    const factor = remainder[index];
    if (factor !== 0) {
      for (let term = 0; term < generator.length; term += 1) remainder[index + term] ^= multiply(generator[term], factor);
    }
  }
  return remainder.slice(data.length);
}

function codewords(value: string): number[] {
  const bytes = new TextEncoder().encode(value);
  if (bytes.length > 106) throw new Error("This local address is too long to encode as a QR code.");
  const bits: number[] = [];
  const append = (value: number, width: number) => {
    for (let offset = width - 1; offset >= 0; offset -= 1) bits.push((value >>> offset) & 1);
  };
  append(0b0100, 4);
  append(bytes.length, 8);
  for (const byte of bytes) append(byte, 8);
  for (let count = 0; count < Math.min(4, DATA_CODEWORDS * 8 - bits.length); count += 1) bits.push(0);
  while (bits.length % 8 !== 0) bits.push(0);
  const data: number[] = [];
  for (let offset = 0; offset < bits.length; offset += 8) data.push(bits.slice(offset, offset + 8).reduce((sum, bit) => (sum << 1) | bit, 0));
  let padding = 0;
  while (data.length < DATA_CODEWORDS) {
    data.push(padding % 2 === 0 ? 0xec : 0x11);
    padding += 1;
  }
  return [...data, ...correction(data)];
}

function formatBits(): number {
  const payload = 0b01000;
  let value = payload << 10;
  for (let bit = 14; bit >= 10; bit -= 1) if (((value >>> bit) & 1) !== 0) value ^= 0x537 << (bit - 10);
  return ((payload << 10) | value) ^ 0x5412;
}

export function makeQrMatrix(value: string): boolean[][] {
  const modules: (boolean | null)[][] = Array.from({ length: SIZE }, () => new Array<boolean | null>(SIZE).fill(null));
  const set = (row: number, column: number, dark: boolean) => {
    if (row >= 0 && row < SIZE && column >= 0 && column < SIZE) modules[row][column] = dark;
  };
  const finder = (centerRow: number, centerColumn: number) => {
    for (let row = -4; row <= 4; row += 1) {
      for (let column = -4; column <= 4; column += 1) {
        const distance = Math.max(Math.abs(row), Math.abs(column));
        set(centerRow + row, centerColumn + column, distance !== 2 && distance !== 4);
      }
    }
  };
  finder(3, 3);
  finder(3, SIZE - 4);
  finder(SIZE - 4, 3);
  for (let row = 0; row < 5; row += 1) {
    for (let column = 0; column < 5; column += 1) {
      const distance = Math.max(Math.abs(row - 2), Math.abs(column - 2));
      set(30 + row - 2, 30 + column - 2, distance === 2 || distance === 0);
    }
  }
  for (let index = 8; index < SIZE - 8; index += 1) {
    if (modules[6][index] === null) set(6, index, index % 2 === 0);
    if (modules[index][6] === null) set(index, 6, index % 2 === 0);
  }
  for (let index = 0; index < 9; index += 1) {
    if (index !== 6) set(index, 8, false);
    if (index !== 6) set(8, index, false);
  }
  for (let index = 0; index < 8; index += 1) {
    set(8, SIZE - 1 - index, false);
    set(SIZE - 1 - index, 8, false);
  }
  set(SIZE - 8, 8, true);
  const words = codewords(value);
  let row = SIZE - 1;
  let direction = -1;
  let bitIndex = 7;
  let wordIndex = 0;
  for (let right = SIZE - 1; right > 0; right -= 2) {
    if (right === 6) right -= 1;
    while (true) {
      for (let side = 0; side < 2; side += 1) {
        const column = right - side;
        if (modules[row][column] !== null) continue;
        let dark = wordIndex < words.length && ((words[wordIndex] >>> bitIndex) & 1) === 1;
        if ((row + column) % 2 === 0) dark = !dark;
        set(row, column, dark);
        bitIndex -= 1;
        if (bitIndex < 0) {
          wordIndex += 1;
          bitIndex = 7;
        }
      }
      row += direction;
      if (row < 0 || row >= SIZE) {
        row -= direction;
        direction = -direction;
        break;
      }
    }
  }
  const format = formatBits();
  const bit = (index: number) => ((format >>> index) & 1) !== 0;
  for (let index = 0; index <= 5; index += 1) set(index, 8, bit(index));
  set(7, 8, bit(6));
  set(8, 8, bit(7));
  set(8, 7, bit(8));
  for (let index = 9; index < 15; index += 1) set(8, 14 - index, bit(index));
  for (let index = 0; index < 8; index += 1) set(8, SIZE - 1 - index, bit(index));
  for (let index = 8; index < 15; index += 1) set(SIZE - 15 + index, 8, bit(index));
  return modules.map(row => row.map(module => module ?? false));
}
