const ColorRed = 1;
const ColorGreen = 2;
const ColorBlue = 3;

function weight(c: number): number {
  switch (c) {
    case ColorRed:
      return 10;
    case ColorGreen:
    case ColorBlue:
      return 25;
    default:
      return 0;
  }
}

function main(): void {
  console.log(weight(ColorRed), weight(ColorGreen), weight(ColorBlue));
}
