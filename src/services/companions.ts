export const pets = new Map([
  ["Малая панда", "panda"],
  ["Дракончик Края", "drake"],
  ["Полярная лисичка", "fox"],
  ["Кибер-дрон Omega", "drone"],
  ["Мудрый совёнок", "owl"],
  ["Слаймик-кубик", "cube"],
]);

export function equippedPet() {
  return localStorage.getItem("omega:equipped_pet") || "";
}

export function equippedCrown() {
  const head = localStorage.getItem("omega:equipped_cosmetic");
  if (head) return head === "Корона Монарха";
  return !localStorage.getItem("omega:equipped_cosmetics");
}

export function gameOutfit() {
  try {
    return {
      crown: equippedCrown(),
      pet: pets.get(equippedPet()) ?? "",
      wings: localStorage.getItem("omega:wings") === "true",
    };
  } catch {
    return null;
  }
}
