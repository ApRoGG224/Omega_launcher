import { afterEach, expect, it } from "vitest";
import { gameOutfit } from "./companions";

afterEach(() => localStorage.clear());

it("keeps unequipped items off and ignores unrecognized pets", () => {
  localStorage.setItem("omega:equipped_cosmetics", '{"head":null}');
  localStorage.setItem("omega:equipped_pet", "../unknown.jar");
  expect(gameOutfit()).toEqual({ crown: false, pet: "", wings: false });
});

it("serializes the visible outfit using only known IDs", () => {
  localStorage.setItem("omega:equipped_cosmetic", "Корона Монарха");
  localStorage.setItem("omega:equipped_pet", "Кибер-дрон Omega");
  localStorage.setItem("omega:wings", "true");
  expect(gameOutfit()).toEqual({ crown: true, pet: "drone", wings: true });
});
