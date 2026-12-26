package com.omega.companion;

public class Smoke {
    public static void main(String[] args) {
        for (String kind : new String[]{"panda", "fox", "drake", "cube", "drone", "owl", ""}) {
            var layer = new Companion.Accessories(null, new Companion.Outfit(true, true, kind));
            if (layer.crown.size()!=9 || layer.wings.size()!=5 || layer.pet.isEmpty()!=kind.isEmpty()) {
                throw new AssertionError(kind);
            }
            System.out.println("ok " + kind + " " + layer.pet.size());
        }
    }
}
