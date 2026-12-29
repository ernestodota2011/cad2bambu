import build123d as bd
from cad import model

@model
def gato():
    pieza = bd.Pos(0, 0, 11.8) * bd.Sphere(15)
    pieza = pieza + bd.Pos(0, -2, 31) * bd.Sphere(13)
    pieza = pieza + bd.Pos(-8, -2, 42.5) * bd.Cone(5.4, 0.65, 11)
    pieza = pieza + bd.Pos(8, -2, 42.5) * bd.Cone(5.4, 0.65, 11)
    pieza = pieza - bd.Pos(-5, -14, 32) * bd.Sphere(2)
    pieza = pieza - bd.Pos(5, -14, 32) * bd.Sphere(2)
    pieza = pieza + bd.Pos(0, -14.65, 28.9) * bd.Sphere(1.65)
    pieza = pieza + bd.Pos(-6, -11, 3.1) * bd.Sphere(4.5)
    pieza = pieza + bd.Pos(6, -11, 3.1) * bd.Sphere(4.5)
    pieza = pieza + bd.Pos(14.3, 4, 10.6) * bd.Rot(90,0,0) * bd.Torus(8.2, 2.7)
    pieza = pieza - bd.Pos(0, 0, -10) * bd.Box(80, 80, 20)
    return pieza

if __name__ == "__main__":
    gato()
