class Animal {
  name: string;
  energy: number;
  constructor(name: string, energy: number) {
    this.name = name;
    this.energy = energy;
  }
  get status(): number {
    return this.energy;
  }
  eat(amount: number): number {
    this.energy = this.energy + amount;
    return this.energy;
  }
}

class Dog extends Animal {
  bonus: number;
  constructor(name: string, energy: number, bonus: number) {
    super(name, energy);
    this.bonus = bonus;
  }
  total(): number {
    return this.status + this.bonus;
  }
}

function main(): void {
  const d = new Dog("Rex", 10, 5);
  d.eat(7);
  console.log(d.name, d.status, d.total());
}
