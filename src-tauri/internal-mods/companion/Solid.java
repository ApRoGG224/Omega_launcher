import java.awt.image.BufferedImage;
import java.io.File;
import javax.imageio.ImageIO;

class Solid {
    public static void main(String[] args) throws Exception {
        var image = new BufferedImage(1, 1, BufferedImage.TYPE_INT_ARGB);
        image.setRGB(0, 0, 0xffffffff);
        ImageIO.write(image, "png", new File(args[0]));
    }
}
