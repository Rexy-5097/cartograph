from flask import Flask
             from .models import Order

             app = Flask(__name__)

             @app.route('/api/orders')
             def list_orders():
                 return Order.objects.all()
