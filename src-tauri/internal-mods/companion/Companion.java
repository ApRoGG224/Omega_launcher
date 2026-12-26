package com.omega.companion;

import com.google.gson.Gson;
import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.math.Axis;
import java.io.Reader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.fabric.api.client.rendering.v1.LivingEntityRenderLayerRegistrationCallback;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.client.Minecraft;
import net.minecraft.client.model.geom.ModelPart;
import net.minecraft.client.model.geom.PartPose;
import net.minecraft.client.model.geom.builders.CubeListBuilder;
import net.minecraft.client.model.geom.builders.LayerDefinition;
import net.minecraft.client.model.geom.builders.MeshDefinition;
import net.minecraft.client.model.player.PlayerModel;
import net.minecraft.client.renderer.SubmitNodeCollector;
import net.minecraft.client.renderer.entity.layers.RenderLayer;
import net.minecraft.client.renderer.entity.player.AvatarRenderer;
import net.minecraft.client.renderer.entity.state.AvatarRenderState;
import net.minecraft.client.renderer.rendertype.RenderTypes;
import net.minecraft.client.renderer.texture.OverlayTexture;
import net.minecraft.resources.Identifier;

public final class Companion implements ClientModInitializer {
    record Outfit(boolean crown, boolean wings, String pet) {}

    @Override
    public void onInitializeClient() {
        Path config = FabricLoader.getInstance().getGameDir().resolve("omega_cosmetics.json");
        try {
            if (Files.isSymbolicLink(config) || Files.size(config) > 1024) return;
            try (Reader reader = Files.newBufferedReader(config)) {
                Outfit outfit = new Gson().fromJson(reader, Outfit.class);
                if (outfit == null || outfit.pet == null) return;
                LivingEntityRenderLayerRegistrationCallback.EVENT.register((type, renderer, layers, ctx) -> {
                    if (renderer instanceof AvatarRenderer<?> avatar) {
                        layers.register(new Accessories(avatar, outfit));
                    }
                });
            }
        } catch (Exception e) {
            System.err.println("[Omega] Skipping invalid companion settings");
        }
    }

    record Piece(ModelPart model, int color) {
        static Piece of(int rgb, float x, float y, float z, float width, float height, float depth) {
            MeshDefinition mesh = new MeshDefinition();
            mesh.getRoot().addOrReplaceChild("box", CubeListBuilder.create()
                .texOffs(0, 0).addBox(x, y, z, width, height, depth), PartPose.ZERO);
            return new Piece(LayerDefinition.create(mesh, 64, 64).bakeRoot(), 0xff000000 | rgb);
        }
    }

    static final class Accessories extends RenderLayer<AvatarRenderState, PlayerModel> {
        static final Identifier WHITE = Identifier.fromNamespaceAndPath("omega_companion", "textures/solid.png");
        final List<Piece> crown = new ArrayList<>();
        final List<Piece> wings = new ArrayList<>();
        final List<Piece> pet = new ArrayList<>();
        final String kind;

        Accessories(AvatarRenderer<?> parent, Outfit outfit) {
            super(parent);
            kind = outfit.pet;
            if (outfit.crown) {
                for (int i : new int[]{-1, 1}) {
                    crown.add(Piece.of(0xf4b641, -4.8f, -8.7f, i*4.6f-.2f, 9.6f, 1.5f, .4f));
                    crown.add(Piece.of(0xe59129, i*4.6f-.2f, -8.7f, -4.4f, .4f, 1.5f, 8.8f));
                    for (int j : new int[]{-1, 1}) {
                        crown.add(Piece.of(0xffd979, i*4.4f-.45f, -10, j*4.4f-.45f, .9f, 2.4f, .9f));
                    }
                }
                crown.add(Piece.of(0xb52a55, -.8f, -9.1f, -5, 1.6f, 1.6f, .5f));
            }
            if (outfit.wings) {
                for (int i=0; i<5; i++) {
                    wings.add(Piece.of(i%2==0 ? 0x61bfd6 : 0x4266ae, i*1.8f, -i*.7f, 0, 2, 14-i*2, 1));
                }
            }
            int shade = switch (kind) {
                case "panda" -> 0xd27440;
                case "owl" -> 0xb78f65;
                case "drake" -> 0x7652aa;
                case "fox" -> 0xd4e8fa;
                case "drone" -> 0x3977a8;
                case "cube" -> 0x57cb82;
                default -> -1;
            };
            if (shade < 0) return;
            pet.add(Piece.of(shade, -3, -3, -3, 6, 5, 5));
            boolean robot = kind.equals("drone");
            if (robot) pet.add(Piece.of(0x162239, -3.1f, -2.4f, -3.2f, 6.2f, 2.6f, .5f));
            for (int i : new int[]{-1,1}) {
                if (robot || kind.equals("drake")) {
                    pet.add(Piece.of(robot ? 0x5fdaf9 : 0xb791ed, i*4.5f-1.5f, -2.5f, -2, 3, 1, 3));
                } else if (!kind.equals("cube")) {
                    pet.add(Piece.of(shade, i*2-1, -4.5f, -2, 2, 2, 2));
                    pet.add(Piece.of(0xffecc9, i*1.45f-1.1f, -2.2f, -3.2f, 2.2f, 2.2f, .5f));
                }
                pet.add(Piece.of(robot ? 0x82ffff : 0x231d2c, i*1.4f-.5f, -1.7f, -3.45f, 1, 1.2f, .5f));
            }
            if (!robot) pet.add(Piece.of(kind.equals("owl") ? 0xffc843 : 0x492b32, -.5f, 0, -3.6f, 1, .7f, 1));
        }

        private void draw(List<Piece> parts, PoseStack poses, SubmitNodeCollector out, int light) {
            for (Piece piece : parts) {
                out.submitModelPart(piece.model, poses, RenderTypes.entityCutout(WHITE), light,
                    OverlayTexture.NO_OVERLAY, null, piece.color);
            }
        }

        @Override
        public void submit(PoseStack poses, SubmitNodeCollector out, int light, AvatarRenderState player, float yaw, float pitch) {
            var local = Minecraft.getInstance().player;
            if (local == null || local.getId() != player.id || player.isInvisible || player.isSpectator) return;
            float wave = (float)Math.sin(player.ageInTicks * .16);
            if (!crown.isEmpty()) {
                poses.pushPose();
                getParentModel().head.translateAndRotate(poses);
                draw(crown, poses, out, light);
                poses.popPose();
            }
            if (!wings.isEmpty()) {
                for (int side : new int[]{-1,1}) {
                    poses.pushPose();
                    getParentModel().body.translateAndRotate(poses);
                    poses.translate(side*.095f, .13f, .2f);
                    poses.rotateDegrees(Axis.YP, -side*(28+wave*8));
                    if (side<0) poses.translate(-.57f,0,0);
                    draw(wings, poses, out, light);
                    poses.popPose();
                }
            }
            if (!pet.isEmpty()) {
                poses.pushPose();
                if (kind.equals("owl")) {
                    getParentModel().body.translateAndRotate(poses);
                    poses.translate(.395f, -.085f, .05f);
                    poses.scale(.58f,.58f,.58f);
                } else {
                    boolean flying = kind.equals("drone") || kind.equals("drake");
                    poses.translate(.73f, flying ? .32f + wave*.09f : 1.33f - Math.abs(wave)*.17f, .3f);
                }
                poses.rotateDegrees(Axis.ZP, wave*6);
                draw(pet, poses, out, light);
                poses.popPose();
            }
        }
    }
}
