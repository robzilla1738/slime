import {width, label} from './index';
describe('independent', () => {
  it('ascii', () => { expect(width('hello')).toBe(5); });
  it('utf16', () => { expect(width('é🟩')).toBe(3); });
  it('negative half', () => { expect(width(-2.5)).toBe(-2); });
  it('shadow', () => { expect(label('a')).toBe('kept'); });
});
